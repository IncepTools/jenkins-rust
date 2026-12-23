package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResult;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.util.List;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Reads many fingerprint records with {@code LoadBatch} instead of one {@code Load} each, for one
 * run of a scan (the cleanup, the sync). Create one per run.
 *
 * <p>Ids are sent at most {@link #maxIds} per call, each call with the configured deadline. The
 * service may answer a prefix only (it bounds the bytes of one response); the rest is asked for
 * again. Each result is handed to the action as soon as its response arrives, so at most one
 * response is held in memory.
 *
 * <p><b>Fallback, never a guess.</b> An id the batch did not answer is handed to the action with
 * {@code null}: the caller then reads it the per-record way ({@code Load}), which gives the same
 * answer or the same error as before batching existed. That happens for a record the service
 * reports {@code failed}, and for every remaining id of the run once a call fails: a service
 * older than {@code LoadBatch} ({@code UNIMPLEMENTED}), a smaller id limit
 * ({@code INVALID_ARGUMENT}), a deadline or an outage mid-scan, or an answer that does not match
 * the request. Nothing is written on the strength of a batch alone.
 */
final class BatchReader {

    private static final Logger LOGGER = Logger.getLogger(BatchReader.class.getName());

    /** Most ids per {@code LoadBatch} call; the service's default limit is 1000. */
    static volatile int maxIds = 256;

    /**
     * False makes every reader start in the per-record mode, as before {@code LoadBatch} existed.
     * Only for measuring the difference (FingerprintCleanupBenchmark); never set in production.
     */
    static volatile boolean batching = true;

    /** What to do with one id, in request order. */
    interface Action {
        /**
         * @param id the id
         * @param result its batch result, or null: read it the per-record way
         * @param writeSeqBefore {@link ScanCache#writeSeq()} taken before the call that read it
         */
        void accept(@NonNull String id, @CheckForNull LoadBatchResult result, long writeSeqBefore);
    }

    private boolean enabled = batching;
    private long calls;
    private String disabledBecause;

    /** @return the {@code LoadBatch} calls made by this reader */
    long calls() {
        return calls;
    }

    /** @return why batching stopped for this run, or null if it did not */
    @CheckForNull
    String disabledBecause() {
        return disabledBecause;
    }

    /**
     * Reads {@code ids} and calls {@code action} for each, in order. Exceptions from the action
     * propagate.
     *
     * @param ids valid fingerprint ids
     * @param action what to do with each
     */
    void forEach(@NonNull List<String> ids, @NonNull Action action) {
        int i = 0;
        int n = ids.size();
        while (i < n) {
            if (!enabled) {
                action.accept(ids.get(i), null, ScanCache.writeSeq());
                i++;
                continue;
            }
            List<String> chunk = ids.subList(i, Math.min(n, i + Math.max(1, maxIds)));
            long before = ScanCache.writeSeq();
            LoadBatchResponse resp;
            try {
                calls++;
                resp = FingerprintsConnection.get().batchBlocking()
                        .loadBatch(LoadBatchRequest.newBuilder().addAllIds(chunk).build());
            } catch (StatusRuntimeException e) {
                disable(e);
                continue;
            }
            List<LoadBatchResult> results = resp.getResultsList();
            if (results.isEmpty() || results.size() > chunk.size()) {
                disable("LoadBatch answered " + results.size() + " results for " + chunk.size() + " ids");
                continue;
            }
            for (LoadBatchResult r : results) {
                String id = ids.get(i);
                if (!id.equals(r.getId())) {
                    disable("LoadBatch answered " + r.getId() + " where " + id + " was asked for");
                    break;
                }
                i++;
                action.accept(id, r.getFailed() ? null : r, before);
            }
        }
    }

    private void disable(StatusRuntimeException e) {
        Status.Code code = e.getStatus().getCode();
        String why = GrpcChannels.describe(e, JrFingerprintsConfiguration.get().isTlsEnabled(), FingerprintsConnection.SERVICE);
        if (code == Status.Code.UNIMPLEMENTED || code == Status.Code.INVALID_ARGUMENT) {
            disabledBecause = "LoadBatch not usable (" + code + "): " + why;
            LOGGER.log(Level.INFO, "jr-fingerprints: {0}; reading one record per call for the rest of this run",
                    disabledBecause);
        } else {
            disable("LoadBatch failed: " + why);
        }
        enabled = false;
    }

    private void disable(String why) {
        disabledBecause = why;
        enabled = false;
        LOGGER.log(Level.WARNING, "jr-fingerprints: {0}; reading one record per call for the rest of this run", why);
    }
}
