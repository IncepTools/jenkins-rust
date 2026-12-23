package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResult;
import java.util.HashMap;
import java.util.Map;

/**
 * Lets the cleanup hand a record it already read with {@code LoadBatch} to core, so that core's
 * own path ({@code Fingerprint.load(id)}, then {@code Jenkins._getFingerprint} inside
 * {@code FingerprintStorage.cleanFingerprint}) gets it from {@link JrFingerprintStorage#load}
 * without another round trip.
 *
 * <p><b>Scope.</b> Only the thread running the cleanup sees a record, and only while it processes
 * that one id ({@link #serve} … {@link #clear}). Every other load, on any thread, is unchanged.
 *
 * <p><b>Never stale.</b> While any scan runs, every {@code save} and {@code delete} through
 * {@link JrFingerprintStorage} is numbered once its call has ended (succeeded or not):
 * {@link #wrote}. The cleanup takes {@link #writeSeq()} before each {@code LoadBatch} call. A
 * record is served only if no write of its id ended after that point; otherwise the load goes to
 * jr-fingerprints as before. A write that ended before the point was applied before the batch read
 * it, so the batch already holds it. The controller is the only writer of jr-fingerprints. Write
 * numbers are kept per id while a scan runs, at most {@link #MAX_TRACKED}; past that, every record
 * read before the overflow is treated as stale.
 */
final class ScanCache {

    /** Most ids whose last write is remembered while a scan runs. */
    static final int MAX_TRACKED = 100_000;

    private static final Object LOCK = new Object();
    private static long writes;
    private static int scans;
    private static long overflowAt = -1;
    private static final Map<String, Long> LAST_WRITE = new HashMap<>();

    private static final ThreadLocal<Served> CURRENT = new ThreadLocal<>();

    private record Served(String id, LoadBatchResult result, long writeSeqBefore) {}

    private ScanCache() {}

    /** A scan starts: writes are numbered from now on. Pair with {@link #end()}. */
    static void begin() {
        synchronized (LOCK) {
            scans++;
        }
    }

    /** A scan ended. When none is left, the write numbers are dropped. */
    static void end() {
        CURRENT.remove();
        synchronized (LOCK) {
            scans = Math.max(0, scans - 1);
            if (scans == 0) {
                LAST_WRITE.clear();
                overflowAt = -1;
            }
        }
    }

    /** @return the number of the last write that ended */
    static long writeSeq() {
        synchronized (LOCK) {
            return writes;
        }
    }

    /**
     * A {@code save} or {@code delete} of this id has ended. Call after the call, in a
     * {@code finally}. Cheap; does nothing while no scan runs.
     *
     * @param id the fingerprint id
     */
    static void wrote(@NonNull String id) {
        synchronized (LOCK) {
            if (scans == 0) {
                return;
            }
            long seq = ++writes;
            if (LAST_WRITE.size() >= MAX_TRACKED && !LAST_WRITE.containsKey(id)) {
                overflowAt = seq;
            } else {
                LAST_WRITE.put(id, seq);
            }
        }
    }

    /**
     * Offers the batch result of {@code id} to loads on this thread until {@link #clear()}.
     *
     * @param id the id being processed
     * @param result its batch result (not failed)
     * @param writeSeqBefore {@link #writeSeq()} taken before the call that read it
     */
    static void serve(@NonNull String id, @NonNull LoadBatchResult result, long writeSeqBefore) {
        CURRENT.set(new Served(id, result, writeSeqBefore));
    }

    /** Ends {@link #serve}. */
    static void clear() {
        CURRENT.remove();
    }

    /**
     * @param id the id being loaded
     * @return the batch result being served for this id on this thread, if no write of it ended
     *     since it was read; otherwise null (load it from jr-fingerprints)
     */
    @CheckForNull
    static LoadBatchResult lookup(@NonNull String id) {
        Served s = CURRENT.get();
        if (s == null || !s.id().equals(id)) {
            return null;
        }
        synchronized (LOCK) {
            Long last = LAST_WRITE.get(id);
            if ((last != null && last > s.writeSeqBefore()) || overflowAt > s.writeSeqBefore()) {
                return null;
            }
        }
        return s.result();
    }
}
