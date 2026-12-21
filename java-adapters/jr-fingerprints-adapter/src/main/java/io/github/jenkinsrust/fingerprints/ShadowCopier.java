package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Fingerprint;
import hudson.util.DaemonThreadFactory;
import hudson.util.NamingThreadFactory;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.SaveRequest;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.IOException;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Stages 1 and 2: copies fingerprints saved by the stock storage to jr-fingerprints, in the
 * background, and checks each copy by reading it back.
 *
 * <ul>
 *   <li>Saves are snapshotted ({@link FingerprintRecords#encode}) on the saving thread and queued
 *       per id; a newer save of the same fingerprint replaces the queued one. The queue is bounded
 *       ({@link #maxPending}); a save that finds it full is dropped and counted as a failed copy.</li>
 *   <li>One worker thread sends them: {@code Save}, then {@code Load}, then compares the record
 *       read back with the one sent. Equal is a verified copy, different a mismatch, a call failure
 *       a failed copy; all three feed {@link MigrationGuard}.</li>
 *   <li>Nothing is queued while the adapter is off, while jr-fingerprints is not up at the last
 *       probe (counted as skipped; the next sync catches up), or once {@link JrFingerprintStorage}
 *       is the selected storage.</li>
 * </ul>
 *
 * <p>The stock save has already succeeded when a copy is queued: nothing here can affect it.
 */
final class ShadowCopier {

    private static final Logger LOGGER = Logger.getLogger(ShadowCopier.class.getName());
    private static final ShadowCopier INSTANCE = new ShadowCopier();

    /** Most fingerprints waiting to be copied. */
    static volatile int maxPending = 10_000;

    private final Map<String, io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> pending = new LinkedHashMap<>();
    private boolean draining;
    private String inFlight;

    /** One worker thread, started on demand and ended when idle, so nothing needs stopping. */
    private final ThreadPoolExecutor worker = new ThreadPoolExecutor(0, 1, 30, TimeUnit.SECONDS,
            new LinkedBlockingQueue<>(), new NamingThreadFactory(new DaemonThreadFactory(), "jr-fingerprints shadow copy"));

    private final AtomicLong queued = new AtomicLong();
    private final AtomicLong verified = new AtomicLong();
    private final AtomicLong mismatched = new AtomicLong();
    private final AtomicLong failed = new AtomicLong();
    private final AtomicLong dropped = new AtomicLong();
    private final AtomicLong skipped = new AtomicLong();

    private ShadowCopier() {}

    /** @return the process-wide copier */
    static @NonNull ShadowCopier get() {
        return INSTANCE;
    }

    /**
     * Queues a copy of a fingerprint the stock storage just saved. Cheap; no network I/O.
     *
     * @param fp the saved fingerprint
     */
    void offer(@NonNull Fingerprint fp) {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        if (!cfg.isActive() || JrFingerprintStorage.isSelected()) {
            return;
        }
        if (!FingerprintsConnection.get().isUpForDecision()) {
            skipped.incrementAndGet();
            return;
        }
        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r;
        try {
            r = FingerprintRecords.encode(fp);
        } catch (IOException | RuntimeException e) {
            failed.incrementAndGet();
            LOGGER.log(Level.FINE, "can't copy fingerprint " + fp.getHashString(), e);
            MigrationGuard.get().recordIncomplete(fp.getHashString(), String.valueOf(e.getMessage()));
            return;
        }
        synchronized (this) {
            if (!pending.containsKey(r.getId()) && pending.size() >= maxPending) {
                dropped.incrementAndGet();
            } else {
                pending.remove(r.getId()); // re-insert: the newest save goes to the end
                pending.put(r.getId(), r);
                queued.incrementAndGet();
                if (!draining) {
                    draining = true;
                    worker.execute(this::drain);
                }
                return;
            }
        }
        MigrationGuard.get().recordIncomplete(r.getId(), "copy queue full (" + maxPending + ")");
    }

    /** @return whether a copy of this fingerprint is queued or being sent */
    synchronized boolean isPending(@NonNull String id) {
        return pending.containsKey(id) || id.equals(inFlight);
    }

    /**
     * Waits until nothing is queued or being sent. For tests and the sync job.
     *
     * @param timeoutMillis how long to wait at most
     * @return whether the copier is idle
     * @throws InterruptedException if interrupted
     */
    synchronized boolean awaitIdle(long timeoutMillis) throws InterruptedException {
        long end = System.currentTimeMillis() + timeoutMillis;
        while (draining) {
            long left = end - System.currentTimeMillis();
            if (left <= 0) {
                return false;
            }
            wait(left);
        }
        return true;
    }

    private void drain() {
        while (true) {
            io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r;
            synchronized (this) {
                Iterator<io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> it = pending.values().iterator();
                if (!it.hasNext()) {
                    draining = false;
                    inFlight = null;
                    notifyAll();
                    return;
                }
                r = it.next();
                it.remove();
                inFlight = r.getId();
            }
            copy(r);
        }
    }

    private void copy(io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r) {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        if (!cfg.isActive() || JrFingerprintStorage.isSelected()) {
            return; // switched off or over while queued: nothing to verify against
        }
        try {
            FingerprintsConnection c = FingerprintsConnection.get();
            c.blocking().save(SaveRequest.newBuilder().setFingerprint(r).build());
            LoadResponse back = c.blocking().load(LoadRequest.newBuilder().setId(r.getId()).build());
            if (back.getFound() && back.getFingerprint().equals(r)) {
                verified.incrementAndGet();
                MigrationGuard.get().recordMatch();
            } else {
                mismatched.incrementAndGet();
                MigrationGuard.get().recordMismatch(r.getId(), back.getFound()
                        ? "reads back different from what was sent" : "is missing right after it was saved");
            }
        } catch (StatusRuntimeException e) {
            failed.incrementAndGet();
            String why = GrpcChannels.describe(e, cfg.isTlsEnabled(), FingerprintsConnection.SERVICE);
            LOGGER.log(Level.FINE, "copy of fingerprint {0} failed: {1}", new Object[] {r.getId(), why});
            MigrationGuard.get().recordIncomplete(r.getId(), why);
        } catch (RuntimeException e) {
            failed.incrementAndGet();
            LOGGER.log(Level.WARNING, "copy of fingerprint " + r.getId() + " failed", e);
            MigrationGuard.get().recordIncomplete(r.getId(), String.valueOf(e));
        }
    }

    /** @return the number of verified copies since start */
    long verified() {
        return verified.get();
    }

    /** @return the number of copies that read back different since start */
    long mismatched() {
        return mismatched.get();
    }

    /** @return the number of failed copies since start */
    long failed() {
        return failed.get();
    }

    /** @return the number of saves not copied because jr-fingerprints was down, since start */
    long skipped() {
        return skipped.get();
    }

    /** @return the number of saves dropped because the queue was full, since start */
    long dropped() {
        return dropped.get();
    }

    /** @return the counters, for the configuration page */
    String describe() {
        int waiting;
        synchronized (this) {
            waiting = pending.size();
        }
        return String.format(Locale.ROOT,
                "queued %d, verified %d, mismatched %d, failed %d, dropped %d, skipped while down %d, waiting %d",
                queued.get(), verified.get(), mismatched.get(), failed.get(), dropped.get(), skipped.get(), waiting);
    }

    @Override
    public String toString() {
        return describe();
    }
}
