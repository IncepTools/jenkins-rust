package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Run;
import hudson.util.DaemonThreadFactory;
import hudson.util.NamingThreadFactory;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.common.Traceparent;
import io.github.jenkinsrust.proto.artifacts.v1.BeginArchiveRequest;
import io.github.jenkinsrust.proto.artifacts.v1.BeginArchiveResponse;
import io.github.jenkinsrust.proto.artifacts.v1.CommitRequest;
import io.github.jenkinsrust.proto.artifacts.v1.DeleteRequest;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.SortedMap;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.model.StandardArtifactManager;
import jenkins.util.VirtualFile;

/**
 * Background work of the adapter, off the build's thread and off every Jenkins lock:
 *
 * <ul>
 *   <li><b>Copy</b> (all stages): after the stock {@code archive()} returned, the files it archived
 *       are read from the stock archive on the controller and sent to jr-artifacts
 *       (BeginArchive, one Upload per file, Commit). The copies of one build run in order.</li>
 *   <li><b>Verify</b> (all stages): when the build is finalized, every file of the stock archive is
 *       hashed and compared with a recursive List of the copy. The outcome is written to
 *       {@link CopyState} and reported to {@link ArtifactsMigrationGuard}.</li>
 *   <li><b>Compare</b> (stage 2): the first time a verified build's artifacts are looked at, every
 *       file is read back from jr-artifacts and compared with the stock file.</li>
 *   <li><b>Delete</b>: when core deletes a build's artifacts, the copy is deleted too.</li>
 * </ul>
 *
 * <p>Everything is bounded: two copy threads with a queue of {@value #QUEUE} builds, one compare
 * thread with a queue of {@value #COMPARE_QUEUE}. A copy that cannot be queued is recorded as
 * incomplete, never silently dropped; a comparison that cannot be queued is counted as skipped.
 */
final class ShadowCopier {

    private static final Logger LOGGER = Logger.getLogger(ShadowCopier.class.getName());
    private static final ShadowCopier INSTANCE = new ShadowCopier();

    static final int QUEUE = 1000;
    static final int COMPARE_QUEUE = 100;
    /** Uploads named in one Commit; jr-artifacts' default limit. */
    static final int MAX_UPLOADS_PER_COMMIT = 10_000;
    /** Builds remembered as compared (stage 2) since Jenkins started. */
    static final int MAX_COMPARED = 10_000;

    private final ThreadPoolExecutor copyPool = pool("jr-artifacts copy", 2, QUEUE);
    private final ThreadPoolExecutor comparePool = pool("jr-artifacts compare", 1, COMPARE_QUEUE);
    private final Map<String, BuildCopy> active = new ConcurrentHashMap<>();
    private final Set<String> compared = Collections.newSetFromMap(Collections.synchronizedMap(new LinkedHashMap<>() {
        private static final long serialVersionUID = 1L;

        @Override
        protected boolean removeEldestEntry(Map.Entry<String, Boolean> eldest) {
            return size() > MAX_COMPARED;
        }
    }));

    private ShadowCopier() {}

    static ShadowCopier get() {
        return INSTANCE;
    }

    private static ThreadPoolExecutor pool(String name, int threads, int queue) {
        ThreadPoolExecutor p = new ThreadPoolExecutor(threads, threads, 60, TimeUnit.SECONDS,
                new ArrayBlockingQueue<>(queue), new NamingThreadFactory(new DaemonThreadFactory(), name));
        p.allowCoreThreadTimeOut(true);
        return p;
    }

    /** @return true when nothing is queued or running (for tests) */
    boolean isIdle() {
        return active.isEmpty() && copyPool.getActiveCount() == 0 && copyPool.getQueue().isEmpty()
                && comparePool.getActiveCount() == 0 && comparePool.getQueue().isEmpty();
    }

    /** Forgets in-memory state between tests (Jenkins restarts, the JVM does not). */
    void resetForTests() {
        compared.clear();
        active.clear();
    }

    // ---------------------------------------------------------------- copy and verify

    /** The copies of one build, run in order on {@link #copyPool}. */
    private final class BuildCopy {
        final Run<?, ?> run;
        final String id;
        final Supplier<String> traceparent;
        private final ArrayDeque<Task> tasks = new ArrayDeque<>();
        private boolean running;
        volatile CopyState state;
        volatile String failure;
        long files;
        long bytes;

        BuildCopy(Run<?, ?> run) {
            this.run = run;
            this.id = run.getExternalizableId();
            this.traceparent = Traceparent.forRun(run);
        }

        void fail(String why) {
            if (failure == null) {
                failure = why;
            }
        }

        void submit(Task t) {
            synchronized (this) {
                tasks.add(t);
                if (running) {
                    return;
                }
                running = true;
            }
            try {
                copyPool.execute(this::drain);
            } catch (RejectedExecutionException e) {
                rejected();
            }
        }

        private void rejected() {
            List<Task> dropped;
            synchronized (this) {
                dropped = new ArrayList<>(tasks);
                tasks.clear();
                running = false;
            }
            fail("the copy queue is full (" + QUEUE + " builds)");
            for (Task t : dropped) {
                if (t.isFinalize()) {
                    t.run(); // records the incomplete copy: file I/O only, no network
                }
            }
        }

        private void drain() {
            while (true) {
                Task t;
                synchronized (this) {
                    t = tasks.poll();
                    if (t == null) {
                        running = false;
                        return;
                    }
                }
                try {
                    t.run();
                } catch (RuntimeException e) {
                    LOGGER.log(Level.WARNING, "jr-artifacts copy task failed for " + id, e);
                    fail(String.valueOf(e));
                }
            }
        }
    }

    private interface Task extends Runnable {
        default boolean isFinalize() {
            return false;
        }
    }

    /**
     * Queues a copy of files the stock manager just archived. Never blocks and does no I/O.
     *
     * @param run the build
     * @param stockRoot the stock archive of the build
     * @param paths the paths archived by this call, relative to the archive root
     */
    void copyAsync(@NonNull Run<?, ?> run, @NonNull VirtualFile stockRoot, @NonNull Collection<String> paths) {
        BuildCopy bc = active.computeIfAbsent(run.getExternalizableId(), k -> new BuildCopy(run));
        List<String> sorted = new ArrayList<>(paths);
        Collections.sort(sorted);
        bc.submit(() -> copy(bc, stockRoot, sorted));
    }

    private void copy(BuildCopy bc, VirtualFile stockRoot, List<String> paths) {
        if (bc.failure != null) {
            return; // already abandoned; the outcome is recorded when the build is finalized
        }
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        if (!cfg.isActive()) {
            bc.fail("the adapter was disabled during the build");
            return;
        }
        ArtifactsConnection conn = ArtifactsConnection.get();
        String tp = bc.traceparent.get();
        try {
            File dir = bc.run.getRootDir();
            if (bc.state == null) {
                CopyState existing = CopyState.read(dir);
                if (existing == null) {
                    // First copy of this build: start from an empty copy, in case a deleted or
                    // renamed job left one under the same name and number.
                    BuildKey key = BuildKey.of(bc.run);
                    conn.blocking(tp).delete(DeleteRequest.newBuilder().setBuild(key.toProto()).build());
                    bc.state = new CopyState(key.job(), key.number(), CopyState.State.COPYING, 0, 0);
                } else {
                    bc.state = existing.with(CopyState.State.COPYING, existing.files, existing.bytes);
                }
                bc.state.write(dir);
            }
            BuildKey key = BuildKey.of(bc.state);
            BeginArchiveResponse begin = null;
            long beganAt = 0;
            List<String> uploads = new ArrayList<>();
            for (String path : paths) {
                VirtualFile vf = stockRoot.child(path);
                if (!vf.isFile()) {
                    // Not a regular file inside the archive (for example a symbolic link that
                    // leaves it): the copy cannot hold it, and stage 3 serves such an archive
                    // from the stock archive (Listing.stockOnlyReason).
                    LOGGER.log(Level.FINE, "not copying {0} of {1}: not a regular file in the stock archive", new Object[] {path, bc.id});
                    continue;
                }
                long now = System.nanoTime();
                if (begin == null || now - beganAt > TimeUnit.SECONDS.toNanos(Math.max(1, begin.getTokenTtlSeconds() / 2))) {
                    begin = conn.blocking(tp).beginArchive(BeginArchiveRequest.newBuilder().setBuild(key.toProto()).build());
                    beganAt = now;
                }
                long length = vf.length();
                if (begin.getMaxFileBytes() > 0 && length > begin.getMaxFileBytes()) {
                    bc.fail(path + " has " + length + " bytes; jr-artifacts accepts at most " + begin.getMaxFileBytes());
                    return;
                }
                Uploader.Uploaded up;
                try (InputStream in = vf.open()) {
                    up = Uploader.upload(conn.transfer(tp), begin.getWriteToken(), path, in,
                            (int) Math.min(Integer.MAX_VALUE, begin.getMaxUploadMessageBytes()),
                            TimeUnit.SECONDS.toMillis(cfg.getTransferDeadlineSeconds()));
                }
                uploads.add(up.uploadId());
                bc.files++;
                bc.bytes += up.size();
                ArtifactsStats.get().filesCopied.incrementAndGet();
                ArtifactsStats.get().bytesCopied.addAndGet(up.size());
            }
            // jr-artifacts limits the uploads per Commit. Only an archive() call of more files
            // than that is committed in several steps (each one atomic).
            for (int i = 0; i < uploads.size(); i += MAX_UPLOADS_PER_COMMIT) {
                conn.blocking(tp).commit(CommitRequest.newBuilder().setBuild(key.toProto())
                        .addAllUploadIds(uploads.subList(i, Math.min(uploads.size(), i + MAX_UPLOADS_PER_COMMIT))).build());
            }
        } catch (StatusRuntimeException e) {
            bc.fail(GrpcChannels.describe(e, cfg.isTlsEnabled(), ArtifactsConnection.SERVICE));
        } catch (IOException e) {
            bc.fail(String.valueOf(e.getMessage()));
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            bc.fail("interrupted");
        }
    }

    /**
     * Queues the comparison of a finalized build's copy with its stock archive, after its copies.
     *
     * @param run a finalized build whose artifact manager is {@link JrArtifactManager}
     */
    void finalizeAsync(@NonNull Run<?, ?> run) {
        BuildCopy bc = active.get(run.getExternalizableId());
        if (bc == null) {
            CopyState s = CopyState.read(run.getRootDir());
            if (s == null || s.state != CopyState.State.COPYING) {
                return; // nothing was copied (adapter off), or the outcome is already recorded
            }
            // Copied before a controller restart: what ran before is not known.
            bc = active.computeIfAbsent(run.getExternalizableId(), k -> new BuildCopy(run));
            bc.state = s;
            bc.fail("the controller restarted during the build");
        }
        BuildCopy b = bc;
        b.submit(new Task() {
            @Override
            public void run() {
                verify(b);
            }

            @Override
            public boolean isFinalize() {
                return true;
            }
        });
    }

    private void verify(BuildCopy bc) {
        String build = bc.id;
        try {
            CopyState s = bc.state;
            if (s == null) {
                return; // no archive() call reached the copy (for example the adapter was off)
            }
            if (bc.failure != null) {
                outcome(bc, s.with(CopyState.State.INCOMPLETE, bc.files, bc.bytes));
                ArtifactsStats.get().incomplete.incrementAndGet();
                ArtifactsMigrationGuard.get().recordIncomplete(build, bc.failure);
                LOGGER.log(Level.WARNING, "jr-artifacts copy of {0} abandoned: {1}", new Object[] {build, bc.failure});
                return;
            }
            SortedMap<String, FileDigest> stock;
            SortedMap<String, FileDigest> copy;
            VirtualFile stockRoot = new StandardArtifactManager(bc.run).root();
            try {
                stock = Listing.stock(stockRoot);
                copy = Listing.rust(ArtifactsConnection.get(), BuildKey.of(s), bc.traceparent.get());
            } catch (IOException | RuntimeException e) {
                String why = e instanceof StatusRuntimeException sre
                        ? GrpcChannels.describe(sre, JrArtifactsConfiguration.get().isTlsEnabled(), ArtifactsConnection.SERVICE)
                        : "comparison failed: " + e;
                outcome(bc, s.with(CopyState.State.INCOMPLETE, bc.files, bc.bytes));
                ArtifactsStats.get().incomplete.incrementAndGet();
                ArtifactsMigrationGuard.get().recordIncomplete(build, why);
                LOGGER.log(Level.WARNING, "jr-artifacts copy of {0} not verified: {1}", new Object[] {build, why});
                return;
            }
            String diff = Listing.difference(stock, copy == null ? Collections.emptySortedMap() : copy);
            long files = stock.size();
            long bytes = stock.values().stream().mapToLong(FileDigest::size).sum();
            if (diff == null) {
                String stockOnly = Listing.stockOnlyReason(stockRoot);
                if (stockOnly != null) {
                    LOGGER.log(Level.FINE, "{0} is served from the stock archive in stage 3: it holds {1}", new Object[] {build, stockOnly});
                }
                outcome(bc, s.with(CopyState.State.VERIFIED, files, bytes).withStockOnly(stockOnly != null));
                ArtifactsStats.get().matched.incrementAndGet();
                ArtifactsMigrationGuard.get().recordMatch();
            } else {
                outcome(bc, s.with(CopyState.State.MISMATCH, files, bytes));
                ArtifactsStats.get().mismatched.incrementAndGet();
                ArtifactsMigrationGuard.get().recordMismatch(build, diff);
                LOGGER.log(Level.WARNING, "jr-artifacts copy of {0} differs from the stock archive: {1}", new Object[] {build, diff});
            }
        } finally {
            active.remove(bc.id, bc);
        }
    }

    private static void outcome(BuildCopy bc, CopyState s) {
        bc.state = s;
        try {
            s.write(bc.run.getRootDir());
        } catch (IOException e) {
            LOGGER.log(Level.WARNING, "could not record the jr-artifacts copy state of " + bc.id, e);
        }
    }

    // ---------------------------------------------------------------- stage 2 comparison

    /**
     * Stage 2: queues a read-back comparison of a verified build, once per build since Jenkins
     * started. Never blocks and does no network I/O.
     *
     * @param run the build
     * @param stockRoot its stock archive
     */
    void compareOnFirstAccess(@NonNull Run<?, ?> run, @NonNull VirtualFile stockRoot) {
        String id = run.getExternalizableId();
        if (active.containsKey(id) || !compared.add(id)) {
            return;
        }
        CopyState s = CopyState.read(run.getRootDir());
        if (s == null || s.state != CopyState.State.VERIFIED || !s.isFor(run)) {
            return;
        }
        try {
            comparePool.execute(() -> compare(id, BuildKey.of(s), stockRoot));
        } catch (RejectedExecutionException e) {
            compared.remove(id);
            ArtifactsStats.get().comparesSkipped.incrementAndGet();
        }
    }

    private void compare(String id, BuildKey key, VirtualFile stockRoot) {
        ArtifactsConnection conn = ArtifactsConnection.get();
        if (!JrArtifactsConfiguration.get().isActive() || !conn.isUpForDecision()) {
            compared.remove(id); // try again at the next access
            return;
        }
        try {
            SortedMap<String, FileDigest> stock = Listing.stock(stockRoot);
            SortedMap<String, FileDigest> listed = Listing.rust(conn, key, null);
            if (listed == null || !listed.keySet().equals(stock.keySet())) {
                read(key, false, "the listing differs: "
                        + Listing.difference(stock, listed == null ? Collections.emptySortedMap() : listed));
                return;
            }
            for (Map.Entry<String, FileDigest> e : stock.entrySet()) {
                FileDigest copy;
                try (InputStream in = new RangedReadInputStream(conn, key, e.getKey(), listed.get(e.getKey()).size(), null)) {
                    copy = FileDigest.of(in);
                } catch (IOException x) {
                    if (x.getCause() instanceof StatusRuntimeException sre && sre.getStatus().getCode() == Status.Code.DATA_LOSS) {
                        continue; // already counted as a read mismatch by the stream
                    }
                    throw x;
                }
                boolean equal = copy.equals(e.getValue());
                read(key, equal, e.getKey() + (equal ? "" : ": " + copy.size() + " bytes read, "
                        + e.getValue().size() + " in the stock archive" + (copy.size() == e.getValue().size() ? ", SHA-256 differs" : "")));
            }
        } catch (IOException | RuntimeException e) {
            // The service being unavailable is no evidence of a difference: try again later.
            compared.remove(id);
            LOGGER.log(Level.FINE, "jr-artifacts read-back comparison of " + key + " not finished", e);
        }
    }

    private static void read(BuildKey key, boolean equal, String detail) {
        ArtifactsStats.get().comparedReads.incrementAndGet();
        if (!equal) {
            ArtifactsStats.get().readMismatches.incrementAndGet();
            LOGGER.log(Level.WARNING, "jr-artifacts read-back of {0} differs from the stock archive: {1}", new Object[] {key, detail});
        }
        ArtifactsMigrationGuard.get().recordComparedRead(key.toString(), equal, detail);
    }

    // ---------------------------------------------------------------- delete

    /**
     * Forgets a build's copy and deletes it from jr-artifacts in the background. The state file is
     * deleted at once, so stage 2 and 3 stop using the copy before this returns.
     *
     * @param run the build whose artifacts core is deleting
     */
    void deleteAsync(@NonNull Run<?, ?> run) {
        File dir = run.getRootDir();
        CopyState s = CopyState.read(dir);
        active.remove(run.getExternalizableId());
        try {
            CopyState.delete(dir);
        } catch (IOException e) {
            LOGGER.log(Level.WARNING, "could not delete the jr-artifacts copy state of " + run, e);
        }
        if (s == null) {
            return; // nothing was copied
        }
        BuildKey key = BuildKey.of(s);
        if (!JrArtifactsConfiguration.get().isActive()) {
            LOGGER.log(Level.INFO, "jr-artifacts adapter is off: the copy of {0} stays in jr-artifacts", key);
            return;
        }
        try {
            copyPool.execute(() -> {
                try {
                    ArtifactsConnection.get().blocking(null).delete(DeleteRequest.newBuilder().setBuild(key.toProto()).build());
                } catch (StatusRuntimeException e) {
                    ArtifactsStats.get().deleteFailures.incrementAndGet();
                    LOGGER.log(Level.WARNING, "could not delete the jr-artifacts copy of " + key + ": " + e.getStatus());
                }
            });
        } catch (RejectedExecutionException e) {
            ArtifactsStats.get().deleteFailures.incrementAndGet();
            LOGGER.log(Level.WARNING, "could not queue the deletion of the jr-artifacts copy of {0}", key);
        }
    }

    /**
     * @param run a build
     * @return the recorded copy state, or null
     */
    @CheckForNull
    static CopyState state(@NonNull Run<?, ?> run) {
        return CopyState.read(run.getRootDir());
    }
}
