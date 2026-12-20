package io.github.jenkinsrust.logd;

import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.logd.v1.AppendRequest;
import io.github.jenkinsrust.proto.logd.v1.AppendResponse;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.CloseRequest;
import io.github.jenkinsrust.proto.logd.v1.DeleteRequest;
import io.github.jenkinsrust.proto.logd.v1.LogServiceGrpc;
import io.github.jenkinsrust.proto.logd.v1.OpenRequest;
import io.github.jenkinsrust.proto.logd.v1.OpenResponse;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.ReadResponse;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import io.github.jenkinsrust.proto.logd.v1.StatResponse;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.shaded.io.grpc.stub.StreamObserver;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.RandomAccessFile;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Supplier;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Copies one build's console log to jr-logd in the background, then compares the copy with the
 * stock log at the end of the build (migration stages 1–3, docs/10-migration-plan.md §10.3).
 *
 * <p>The build thread only calls {@link #offer} and {@link #finish}; both return at once and
 * never throw. All gRPC calls and all spill-file I/O run on this session's own worker thread,
 * each gRPC call with a deadline.
 *
 * <p>When jr-logd becomes unavailable mid-build, the worker writes the pending bytes, and every
 * later byte, to a bounded spill file in the build directory. It retries {@code Open} every few
 * seconds; once the service answers, it replays the spill file from the length the service
 * reports, deletes the file and continues normally. Only if the spill file reaches its limit,
 * the service rejects the log, or it stays down for too long after the build ended, is the copy
 * abandoned; that is counted and logged. The build and its stock log are never affected.
 */
final class ShadowSession implements Runnable {

    private static final Logger LOGGER = Logger.getLogger(ShadowSession.class.getName());
    private static final String P = ShadowSession.class.getName();

    /** Upper bound of bytes waiting in memory, per build (docs/03-architecture.md §3.7). */
    static long maxQueuedBytes = Long.getLong(P + ".maxQueuedBytes", 64L * 1024 * 1024);
    /** Upper bound of the spill file, per build. */
    static long maxSpillBytes = Long.getLong(P + ".maxSpillBytes", 256L * 1024 * 1024);
    /** How often to try jr-logd again while spilling. */
    static long spillRetryMillis = Long.getLong(P + ".spillRetryMillis", 5000);
    /** How long to keep trying after the build ended before abandoning the copy. */
    static long spillMaxWaitMillis = Long.getLong(P + ".spillMaxWaitMillis", TimeUnit.HOURS.toMillis(1));
    /** jr-logd makes bytes durable when an Append stream ends: end one at least this often. */
    static long batchMillis = Long.getLong(P + ".batchMillis", 2000);
    /** ... or when this many bytes are pending. */
    static int batchBytes = Integer.getInteger(P + ".batchBytes", 4 * 1024 * 1024);
    /** Each AppendRequest carries at most 1 MiB (contract). */
    static final int MAX_MESSAGE_BYTES = 1024 * 1024;
    /** Read page size; well under the 8 MiB inbound limit. */
    static final int READ_PAGE_BYTES = 1024 * 1024;
    static final int MAX_ATTEMPTS = 3;
    static final String SPILL_FILE = "jr-logd-spill.bin";

    private final String id;
    private final BuildRef build;
    private final File log;
    private final File buildDir;
    private final Mode mode;
    private final LogdConnection conn;
    private final Runnable onDone;
    /** The build's W3C traceparent, asked before each call; returns null when there is none. */
    private final Supplier<String> traceparent;

    /** Serialises "write stock, then queue the copy" so both see bytes in the same order. */
    final Object writeLock = new Object();

    private final LinkedBlockingQueue<byte[]> queue = new LinkedBlockingQueue<>();
    private final AtomicLong queuedBytes = new AtomicLong();
    private final AtomicLong offeredBytes = new AtomicLong();
    private volatile boolean finished;
    private volatile String brokenReason;

    // Worker-thread state.
    private String token;
    private long tokenRenewAt;
    private long serverLength;
    private String lastFailure = "";
    /** Non-null while spilling. */
    private RandomAccessFile spill;
    private File spillFile;
    /** Server length the first spilled byte belongs at. */
    private long spillBase;
    private long spillLength;
    private long nextReplayAt;
    private long finishedSeenAt;
    /**
     * Set by the first successful Open, which found (or made) an empty log. Before it, nothing
     * was sent, so a log jr-logd already holds is not this session's; after it, never deleted.
     */
    private boolean claimed;

    ShadowSession(@NonNull String id, @NonNull BuildRef build, @NonNull File buildDir, @NonNull Mode mode,
            @NonNull LogdConnection conn, @NonNull Runnable onDone, @NonNull Supplier<String> traceparent) {
        this.id = id;
        this.build = build;
        this.buildDir = buildDir;
        this.log = new File(buildDir, "log");
        this.mode = mode;
        this.conn = conn;
        this.onDone = onDone;
        this.traceparent = traceparent;
    }

    private LogServiceGrpc.LogServiceBlockingStub blocking() {
        return conn.blocking(traceparent.get());
    }

    private LogServiceGrpc.LogServiceStub async() {
        return conn.async(traceparent.get());
    }

    // ---- build side: never blocks, never throws ------------------------------------------------

    /** Queues a copy of bytes just written to the stock log. Call while holding {@link #writeLock}. */
    void offer(byte[] b, int off, int len) {
        if (len <= 0) {
            return;
        }
        offeredBytes.addAndGet(len);
        if (brokenReason != null) {
            ShadowStats.get().droppedBytes.addAndGet(len);
            return;
        }
        if (queuedBytes.addAndGet(len) > maxQueuedBytes) {
            queuedBytes.addAndGet(-len);
            ShadowStats.get().droppedBytes.addAndGet(len);
            abandon("memory buffer limit of " + maxQueuedBytes + " bytes reached");
            return;
        }
        byte[] copy = new byte[len];
        System.arraycopy(b, off, copy, 0, len);
        queue.add(copy);
    }

    /** The build's overall log was closed: send what is left, then verify. */
    void finish() {
        finished = true;
    }

    private void abandon(String reason) {
        if (brokenReason == null) {
            brokenReason = reason;
            LOGGER.log(Level.WARNING, "jr-logd copy of {0} abandoned: {1}. The build and its stock log are not affected.",
                    new Object[] {id, reason});
        }
    }

    // ---- worker side ----------------------------------------------------------------------------

    @Override
    public void run() {
        Thread.currentThread().setName("jr-logd shadow " + id);
        try {
            work();
        } catch (InterruptedException e) {
            abandon("interrupted");
            Thread.currentThread().interrupt();
        } catch (IOException | RuntimeException e) {
            abandon("unexpected error: " + e);
            LOGGER.log(Level.FINE, "shadow worker failure", e);
        } finally {
            closeSpill(true);
            if (brokenReason != null) {
                long left = queuedBytes.getAndSet(0);
                ShadowStats.get().droppedBytes.addAndGet(left + Math.max(0, spillLength));
                queue.clear();
                MigrationGuard.get().recordIncomplete(id, brokenReason);
                ShadowStats.get().incomplete.incrementAndGet();
            }
            onDone.run();
        }
    }

    private void work() throws InterruptedException, IOException {
        OpenResult first = open();
        if (first == OpenResult.FATAL) {
            return;
        }
        if (first == OpenResult.RETRY) {
            startSpill(0);
        }
        ByteArrayOutputStream batch = new ByteArrayOutputStream();
        long batchStarted = 0;
        List<byte[]> chunks = new ArrayList<>();
        while (brokenReason == null) {
            // Take everything waiting, not one chunk per pass: a slow replay attempt below must
            // not leave the queue (and the build's memory budget) waiting behind it.
            chunks.clear();
            byte[] head = queue.poll(100, TimeUnit.MILLISECONDS);
            if (head != null) {
                chunks.add(head);
                queue.drainTo(chunks);
            }
            for (byte[] chunk : chunks) {
                if (brokenReason != null) {
                    break;
                }
                queuedBytes.addAndGet(-chunk.length);
                if (spill != null) {
                    spillWrite(chunk);
                    continue;
                }
                if (batch.size() == 0) {
                    batchStarted = System.currentTimeMillis();
                }
                batch.write(chunk, 0, chunk.length);
                if (batch.size() >= batchBytes) {
                    flushBatch(batch);
                }
            }
            boolean drained = head == null && finished && queue.isEmpty();
            if (spill == null && batch.size() > 0 && brokenReason == null
                    && (drained || System.currentTimeMillis() - batchStarted >= batchMillis)) {
                flushBatch(batch);
            }
            if (spill != null && System.currentTimeMillis() >= nextReplayAt) {
                tryReplay();
            }
            if (drained) {
                if (spill == null) {
                    break;
                }
                if (finishedSeenAt == 0) {
                    finishedSeenAt = System.currentTimeMillis();
                } else if (System.currentTimeMillis() - finishedSeenAt > spillMaxWaitMillis) {
                    abandon("jr-logd still unavailable " + spillMaxWaitMillis + " ms after the build ended ("
                            + lastFailure + ")");
                }
            }
        }
        if (brokenReason == null) {
            closeAndVerify();
        }
    }

    /** Sends the batch; if jr-logd is unavailable, starts spilling with it. */
    private void flushBatch(ByteArrayOutputStream batch) throws InterruptedException, IOException {
        byte[] data = batch.toByteArray();
        batch.reset();
        long base = serverLength;
        if (!send(data) && brokenReason == null) {
            startSpill(base);
            spillWrite(data);
        }
    }

    private enum OpenResult { OK, RETRY, FATAL }

    /**
     * Open (or resume) the log and learn its durable length.
     *
     * <p>Until the first Open succeeds, this session has sent nothing, so a log jr-logd already
     * holds under this build's name (closed, or with bytes) is stale and is replaced; see
     * {@link #replaceStale}. After it, a closed log abandons the copy and nothing is deleted.
     */
    private OpenResult open() {
        try {
            OpenResponse r;
            try {
                r = blocking().open(OpenRequest.newBuilder().setBuild(build).build());
                if (!claimed && r.getLength() != 0) {
                    r = replaceStale(r.getLength() + " bytes");
                }
            } catch (StatusRuntimeException e) {
                if (claimed || e.getStatus().getCode() != Status.Code.FAILED_PRECONDITION) {
                    throw e;
                }
                r = replaceStale("closed");
            }
            claimed = true;
            token = r.getWriteToken();
            long ttlMillis = TimeUnit.SECONDS.toMillis(Math.max(1, r.getTokenTtlSeconds()));
            tokenRenewAt = System.currentTimeMillis() + ttlMillis / 2;
            serverLength = r.getLength();
            return OpenResult.OK;
        } catch (StatusRuntimeException e) {
            if (e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
                abandon("Open refused: " + e.getStatus());
                return OpenResult.FATAL;
            }
            lastFailure = "Open: " + e.getStatus();
            return OpenResult.RETRY;
        } catch (StaleLogException e) {
            abandon(e.getMessage());
            return OpenResult.FATAL;
        }
    }

    /**
     * Deletes the log jr-logd holds under this build's name and opens a new one. Called only
     * before this session's first successful Open, when that log cannot be this build's: a
     * session starts only for a build whose stock log is still empty, never while another
     * session of the same name runs ({@link LogdLogStorageFactory}), and it has sent nothing
     * yet. Such a log is left by a deleted job whose name is used again (core deletes a job
     * without calling {@code RunListener.onDeleted} for its builds).
     */
    private OpenResponse replaceStale(String what) throws StaleLogException {
        LOGGER.log(Level.INFO, "jr-logd holds a stale log for {0} ({1}); deleting it before copying this build",
                new Object[] {id, what});
        blocking().delete(DeleteRequest.newBuilder().setBuild(build).build());
        ShadowStats.get().staleDeleted.incrementAndGet();
        OpenResponse r = blocking().open(OpenRequest.newBuilder().setBuild(build).build());
        if (r.getLength() != 0) {
            throw new StaleLogException("jr-logd still holds " + r.getLength() + " bytes for this build after Delete");
        }
        return r;
    }

    private static final class StaleLogException extends Exception {
        private static final long serialVersionUID = 1L;

        StaleLogException(String message) {
            super(message);
        }
    }

    /**
     * Sends one batch, resending what the server did not store.
     *
     * @return true if stored; false if the service is unavailable (spill it) or the copy was
     *     abandoned ({@link #brokenReason} set)
     */
    private boolean send(byte[] data) throws InterruptedException {
        long base = serverLength;
        int from = 0;
        for (int attempt = 1; ; attempt++) {
            if (System.currentTimeMillis() >= tokenRenewAt) {
                long before = serverLength;
                if (open() != OpenResult.OK) {
                    return false;
                }
                if (serverLength != before) {
                    abandon("log length changed on jr-logd (" + before + " -> " + serverLength + ")");
                    return false;
                }
            }
            try {
                long len = append(data, from);
                if (len != base + data.length) {
                    abandon("jr-logd length " + len + " after Append, expected " + (base + data.length));
                    return false;
                }
                serverLength = len;
                return true;
            } catch (StatusRuntimeException e) {
                lastFailure = "Append: " + e.getStatus();
            } catch (ExecutionException e) {
                lastFailure = "Append: " + e.getCause();
            } catch (TimeoutException e) {
                lastFailure = "Append: no response within the deadline";
            }
            if (attempt >= MAX_ATTEMPTS) {
                return false;
            }
            LOGGER.log(Level.FINE, "jr-logd {0} for {1}; resuming", new Object[] {lastFailure, id});
            Thread.sleep(200L * attempt);
            // ABORTED, UNAUTHENTICATED, UNAVAILABLE...: Open again to learn what was stored.
            if (open() != OpenResult.OK) {
                return false;
            }
            long stored = serverLength - base;
            if (stored < 0 || stored > data.length) {
                abandon("jr-logd length " + serverLength + " is outside the batch being resent");
                return false;
            }
            if (stored == data.length) {
                return true;
            }
            from = (int) stored;
        }
    }

    private long append(byte[] data, int from) throws InterruptedException, ExecutionException, TimeoutException {
        CompletableFuture<AppendResponse> result = new CompletableFuture<>();
        StreamObserver<AppendRequest> requests = async().append(new StreamObserver<>() {
            @Override
            public void onNext(AppendResponse value) {
                result.complete(value);
            }

            @Override
            public void onError(Throwable t) {
                result.completeExceptionally(t);
            }

            @Override
            public void onCompleted() {
                result.completeExceptionally(new IOException("Append ended without a response"));
            }
        });
        boolean first = true;
        for (int off = from; off < data.length; off += MAX_MESSAGE_BYTES) {
            int n = Math.min(MAX_MESSAGE_BYTES, data.length - off);
            requests.onNext(AppendRequest.newBuilder()
                    .setWriteToken(first ? token : "")
                    .setData(ByteString.copyFrom(data, off, n))
                    .build());
            first = false;
        }
        requests.onCompleted();
        try {
            // The stub already carries the deadline; wait a little longer than it.
            return result.get(JrLogdConfiguration.get().getDeadlineSeconds() + 1L, TimeUnit.SECONDS).getLength();
        } catch (ExecutionException e) {
            if (e.getCause() instanceof StatusRuntimeException sre) {
                throw sre;
            }
            throw e;
        }
    }

    // ---- spill file -----------------------------------------------------------------------------

    private void startSpill(long base) throws IOException {
        spillFile = new File(buildDir, SPILL_FILE);
        spill = new RandomAccessFile(spillFile, "rw");
        spill.setLength(0);
        spillBase = base;
        spillLength = 0;
        nextReplayAt = System.currentTimeMillis() + spillRetryMillis;
        LOGGER.log(Level.INFO, "jr-logd unavailable for {0} ({1}); spilling the copy to {2} until it is back",
                new Object[] {id, lastFailure, spillFile});
    }

    private void spillWrite(byte[] data) throws IOException {
        if (spillLength + data.length > maxSpillBytes) {
            ShadowStats.get().droppedBytes.addAndGet(data.length);
            abandon("spill file limit of " + maxSpillBytes + " bytes reached (" + lastFailure + ")");
            return;
        }
        spill.seek(spillLength);
        spill.write(data);
        spillLength += data.length;
        ShadowStats.get().spilledBytes.addAndGet(data.length);
    }

    /** Replays the spill file if jr-logd answers again. Leaves it in place if not. */
    private void tryReplay() throws InterruptedException, IOException {
        nextReplayAt = System.currentTimeMillis() + spillRetryMillis;
        if (open() != OpenResult.OK) {
            return;
        }
        long stored = serverLength - spillBase;
        if (stored < 0 || stored > spillLength) {
            abandon("jr-logd length " + serverLength + " does not fit the spilled range " + spillBase + ".."
                    + (spillBase + spillLength));
            return;
        }
        long pos = stored;
        while (pos < spillLength) {
            int n = (int) Math.min(batchBytes, spillLength - pos);
            byte[] buf = new byte[n];
            spill.seek(pos);
            spill.readFully(buf);
            if (!send(buf)) {
                return; // still down (or abandoned); the next try starts from the server length
            }
            ShadowStats.get().replayedBytes.addAndGet(n);
            pos += n;
        }
        LOGGER.log(Level.INFO, "jr-logd is back: replayed {0} spilled bytes of {1}", new Object[] {spillLength - stored, id});
        closeSpill(true);
        spillLength = 0;
    }

    private void closeSpill(boolean delete) {
        if (spill != null) {
            try {
                spill.close();
            } catch (IOException e) {
                LOGGER.log(Level.FINE, "closing spill file", e);
            }
            spill = null;
        }
        if (delete && spillFile != null) {
            try {
                Files.deleteIfExists(spillFile.toPath());
            } catch (IOException e) {
                LOGGER.log(Level.WARNING, "could not delete " + spillFile, e);
            }
            spillFile = null;
        }
    }

    // ---- verification ---------------------------------------------------------------------------

    private void closeAndVerify() throws InterruptedException {
        try {
            blocking().close(CloseRequest.newBuilder().setBuild(build).build());
            Digest local = digestFile(log);
            StatResponse st = blocking().stat(StatRequest.newBuilder().setBuild(build).build());
            Digest remote = st.getExists() ? digestRemote(st.getLength()) : null;
            if (remote != null && remote.length == local.length && remote.sha256.equals(local.sha256)) {
                if (mode != Mode.SHADOW) {
                    VerifiedMarker.write(buildDir, local.length, local.sha256);
                }
                LOGGER.log(Level.FINE, "jr-logd copy of {0} matches: {1} bytes, sha256 {2}",
                        new Object[] {id, local.length, local.sha256});
                MigrationGuard.get().recordMatch();
                ShadowStats.get().matched.incrementAndGet();
            } else {
                String detail = "stock " + local.length + " bytes sha256 " + local.sha256 + "; jr-logd "
                        + (remote == null ? "missing" : remote.length + " bytes sha256 " + remote.sha256)
                        + "; bytes copied " + offeredBytes.get();
                LOGGER.log(Level.WARNING, "jr-logd copy MISMATCH for {0}: {1}", new Object[] {id, detail});
                MigrationGuard.get().recordMismatch(id, detail);
                ShadowStats.get().mismatched.incrementAndGet();
            }
        } catch (StatusRuntimeException | IOException e) {
            abandon("verification failed: " + e);
        }
    }

    private Digest digestRemote(long length) {
        MessageDigest md = sha256();
        long offset = 0;
        while (offset < length) {
            ReadResponse r = blocking().read(ReadRequest.newBuilder()
                    .setBuild(build).setOffset(offset).setLimit(READ_PAGE_BYTES).build());
            if (r.getData().isEmpty()) {
                break;
            }
            md.update(r.getData().asReadOnlyByteBuffer());
            offset += r.getData().size();
        }
        return new Digest(offset, HexFormat.of().formatHex(md.digest()));
    }

    static Digest digestFile(File f) throws IOException {
        MessageDigest md = sha256();
        long n = 0;
        if (f.isFile()) {
            try (InputStream in = Files.newInputStream(f.toPath())) {
                byte[] buf = new byte[64 * 1024];
                int r;
                while ((r = in.read(buf)) != -1) {
                    md.update(buf, 0, r);
                    n += r;
                }
            }
        }
        return new Digest(n, HexFormat.of().formatHex(md.digest()));
    }

    static MessageDigest sha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 is required by every Java platform", e);
        }
    }

    @CheckForNull
    String brokenReason() {
        return brokenReason;
    }

    static final class Digest {
        final long length;
        final String sha256;

        Digest(long length, String sha256) {
            this.length = length;
            this.sha256 = sha256;
        }
    }
}
