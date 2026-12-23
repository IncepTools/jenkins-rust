package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Functions;
import hudson.model.Fingerprint;
import hudson.model.TaskListener;
import hudson.util.LogTaskListener;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.proto.fingerprints.v1.DeleteRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.ListRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.ListResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResult;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.SaveRequest;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;
import java.util.logging.Level;
import java.util.logging.Logger;
import java.util.regex.Pattern;
import jenkins.model.Jenkins;
import jenkins.util.Timer;

/**
 * One sync run: the backfill and reconciliation that the save listener alone can't do. Run by
 * {@link FingerprintSyncWork} once a day and by the <b>Sync now</b> button; never two at once.
 *
 * <p>A run first needs jr-fingerprints to be up. If its health is not known yet (no probe of the
 * configured address has finished, as right after Jenkins starts) the run waits for one probe, at
 * most twice the configured deadline. If the service is down or incompatible the run does nothing,
 * says so in its result and the log, and the next run tries again.
 *
 * <p><b>While the stock storage is configured</b> (stages 1 and 2, and stage 3 before
 * {@link JrFingerprintStorage} is selected) the stock storage is the truth and is only read:
 *
 * <ol>
 *   <li>Every stock fingerprint file ({@code fingerprints/xx/yy/<28 hex>.xml}, the layout the
 *       stock cleanup walks) is loaded through the stock storage and compared with the
 *       jr-fingerprints record. Missing: copied (backfill of fingerprints saved before the adapter
 *       was on, or while jr-fingerprints was down). Different: checked once more, then copied again;
 *       in stage 2 and up it also counts as a mismatch for the rollback rule, and every equal one
 *       as a compared read. Ids with a copy still queued are skipped. The jr-fingerprints records
 *       are read {@value #RECONCILE_CHUNK} stock ids at a time with {@code LoadBatch}
 *       ({@link BatchReader}); an id the batch did not answer is read with {@code Load}, and a
 *       difference is always read again with {@code Load} before it counts.</li>
 *   <li>Every id in jr-fingerprints whose stock file is gone is deleted there (the stock storage
 *       reports no deletions to listeners).</li>
 * </ol>
 *
 * <p>Note: loading a stock file through the stock storage deletes it if it is empty or malformed
 * XML. That is the stock storage's own behaviour, which its daily cleanup applies to every file
 * anyway.
 *
 * <p><b>Once {@link JrFingerprintStorage} is selected</b>, the run is the one-shot migration: every
 * remaining stock file is loaded through core ({@code Fingerprint.load}), which moves it into
 * jr-fingerprints and deletes the file. Core's own stock cleanup does the same for live
 * fingerprints at its next daily run; this only makes it happen now.
 */
final class FingerprintSync {

    private static final Logger LOGGER = Logger.getLogger(FingerprintSync.class.getName());
    private static final Pattern FILE = Pattern.compile("[0-9a-f]{28}\\.xml");
    private static final Pattern DIR = Pattern.compile("[0-9a-f]{2}");
    private static final AtomicBoolean RUNNING = new AtomicBoolean();
    private static volatile String lastResult = "never run";

    /** What one run did. */
    static final class Result {
        long stock;
        long equal;
        long copied;
        long repaired;
        long orphansDeleted;
        long migrated;
        long skipped;
        long errors;
        String aborted;

        @Override
        public String toString() {
            return String.format(Locale.ROOT,
                    "stock files %d, equal %d, copied %d, repaired %d, orphans deleted %d, migrated %d, skipped %d, errors %d%s",
                    stock, equal, copied, repaired, orphansDeleted, migrated, skipped, errors,
                    aborted == null ? "" : "; stopped: " + aborted);
        }
    }

    /** Ends a run early because the configuration changed under it. */
    private static final class Stop extends RuntimeException {
        private static final long serialVersionUID = 1L;

        Stop(String why) {
            super(why, null, false, false);
        }
    }

    private FingerprintSync() {}

    /** @return the outcome of the last run, for the configuration page */
    static String lastResult() {
        return lastResult;
    }

    /**
     * Starts a run on a Jenkins timer thread.
     *
     * @return false if a run is already in progress
     */
    static boolean startAsync() {
        if (RUNNING.get()) {
            return false;
        }
        Timer.get().execute(() -> run(new LogTaskListener(LOGGER, Level.INFO)));
        return true;
    }

    /**
     * Runs once, now, on the calling thread. Call off any Jenkins lock.
     *
     * @param listener where progress goes
     * @return what was done, or null if a run was already in progress or the adapter is off
     */
    static Result run(@NonNull TaskListener listener) {
        if (!JrFingerprintsConfiguration.get().isActive()) {
            return null;
        }
        if (!RUNNING.compareAndSet(false, true)) {
            listener.getLogger().println("jr-fingerprints sync already running");
            return null;
        }
        Result res = new Result();
        try {
            if (serviceUp(res)) { // otherwise skipped, and the result says why
                if (JrFingerprintStorage.isSelected()) {
                    migrate(listener, res);
                } else {
                    reconcile(listener, res);
                }
            }
        } catch (Stop e) {
            res.aborted = e.getMessage();
        } catch (StatusRuntimeException e) {
            res.aborted = GrpcChannels.describe(e, JrFingerprintsConfiguration.get().isTlsEnabled(), FingerprintsConnection.SERVICE);
        } catch (RuntimeException e) {
            res.aborted = String.valueOf(e);
            LOGGER.log(Level.WARNING, "jr-fingerprints sync failed", e);
        } finally {
            lastResult = new Date() + ": " + res;
            RUNNING.set(false);
        }
        listener.getLogger().println("jr-fingerprints sync: " + res);
        if (res.skipped > 0 && JrFingerprintStorage.isSelected()) {
            LOGGER.log(Level.WARNING, "jr-fingerprints sync left {0} stock fingerprint files in place because "
                    + "jr-fingerprints was not up; they are moved at the next sync", res.skipped);
        }
        return res;
    }

    /**
     * Whether jr-fingerprints is up, so this run can do anything. A run that starts before the first
     * health probe of the configured address finished (right after Jenkins started, for example)
     * waits for that probe instead of treating "not probed yet" as "down": two calls, each with the
     * configured deadline, so at most twice the deadline. A known DOWN or INCOMPATIBLE is not probed
     * again: the run is skipped and the stock storage stays the truth until the next run. A skipped
     * run says so in its result (shown on the configuration page) and in the log.
     */
    private static boolean serviceUp(Result res) {
        FingerprintsConnection c = FingerprintsConnection.get();
        long waitMillis = 2 * TimeUnit.SECONDS.toMillis(JrFingerprintsConfiguration.get().getDeadlineSeconds());
        if (c.awaitHealth(waitMillis)) {
            return true;
        }
        res.aborted = "not run, jr-fingerprints is not up (" + c.describeHealth()
                + "); the stock storage stays the truth until the next sync";
        LOGGER.log(Level.WARNING, "jr-fingerprints sync skipped: {0}", res.aborted);
        return false;
    }

    /** Stock ids read from disk before their jr-fingerprints records are read in one batch. */
    static final int RECONCILE_CHUNK = 1000;

    private static void reconcile(TaskListener listener, Result res) {
        boolean compare = JrFingerprintsConfiguration.get().getEffectiveMode() != Mode.SHADOW;
        ShadowCopier copier = ShadowCopier.get();
        FingerprintsConnection c = FingerprintsConnection.get();
        BatchReader reader = new BatchReader();
        List<String> chunk = new ArrayList<>(RECONCILE_CHUNK);
        BatchReader.Action action = (id, batched, before) -> {
            res.stock++;
            if (!JrFingerprintsConfiguration.get().isActive() || JrFingerprintStorage.isSelected()) {
                throw new Stop("the adapter was switched off, or its storage selected, during the run");
            }
            if (copier.isPending(id)) {
                res.skipped++;
                return;
            }
            try {
                io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint stock = stockRecord(id);
                if (stock == null) {
                    return; // deleted meanwhile, or malformed (the stock storage removed it)
                }
                // The record read in the batch (before the stock file), or one Load if the batch
                // did not answer. Either way a difference is read again below before it counts.
                LoadResponse rust = batched != null
                        ? asLoadResponse(batched)
                        : c.blocking().load(LoadRequest.newBuilder().setId(id).build());
                if (!rust.getFound()) {
                    c.blocking().save(SaveRequest.newBuilder().setFingerprint(stock).build());
                    res.copied++;
                    return;
                }
                if (!rust.getFingerprint().equals(stock)) {
                    // A save may have raced with this run: read both again before calling it a mismatch.
                    stock = stockRecord(id);
                    rust = c.blocking().load(LoadRequest.newBuilder().setId(id).build());
                    if (stock == null || copier.isPending(id)) {
                        res.skipped++;
                        return;
                    }
                }
                boolean equal = rust.getFound() && rust.getFingerprint().equals(stock);
                if (compare) {
                    MigrationGuard.get().recordCompared(id, equal);
                }
                if (equal) {
                    res.equal++;
                } else {
                    c.blocking().save(SaveRequest.newBuilder().setFingerprint(stock).build());
                    res.repaired++;
                    listener.getLogger().println("fingerprint " + id + " differed in jr-fingerprints; copied again");
                }
            } catch (IOException e) {
                res.errors++;
                Functions.printStackTrace(e, listener.error("Failed to sync " + id));
            }
        };
        forEachStockId(id -> {
            chunk.add(id);
            if (chunk.size() >= RECONCILE_CHUNK) {
                reader.forEach(chunk, action);
                chunk.clear();
            }
        });
        reader.forEach(chunk, action);
        chunk.clear();
        // Copies whose stock file is gone: the stock storage deleted them.
        String token = "";
        do {
            ListResponse page = c.blocking().list(ListRequest.newBuilder().setPageToken(token).build());
            for (String id : page.getIdsList()) {
                if (FingerprintRecords.isValidId(id) && !JrFingerprintStorage.stockFile(id).exists()
                        && !copier.isPending(id)) {
                    c.blocking().delete(DeleteRequest.newBuilder().setId(id).build());
                    res.orphansDeleted++;
                }
            }
            token = page.getNextPageToken();
        } while (!token.isEmpty());
    }

    private static LoadResponse asLoadResponse(LoadBatchResult r) {
        LoadResponse.Builder b = LoadResponse.newBuilder().setFound(r.getFound());
        if (r.getFound()) {
            b.setFingerprint(r.getFingerprint());
        }
        return b.build();
    }

    private static io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint stockRecord(String id) throws IOException {
        Fingerprint fp = JrFingerprintStorage.fileStorage().load(id);
        return fp == null ? null : FingerprintRecords.encode(fp);
    }

    private static void migrate(TaskListener listener, Result res) {
        forEachStockId(id -> {
            res.stock++;
            if (!JrFingerprintStorage.isSelected()) {
                throw new Stop("another fingerprint storage was selected during the run");
            }
            try {
                // Core moves it: our load reports it missing while jr-fingerprints is up.
                Fingerprint.load(id);
                if (JrFingerprintStorage.stockFile(id).exists()) {
                    res.skipped++; // jr-fingerprints not up at the last probe: left for later
                } else {
                    res.migrated++;
                }
            } catch (IOException e) {
                res.errors++;
                Functions.printStackTrace(e, listener.error("Failed to migrate " + id));
            }
        });
    }

    /** Calls {@code action} for the id of every stock fingerprint file, in directory order. */
    private static void forEachStockId(Consumer<String> action) {
        File root = new File(Jenkins.get().getRootDir(), "fingerprints");
        for (File d1 : sorted(root.listFiles(f -> f.isDirectory() && DIR.matcher(f.getName()).matches()))) {
            for (File d2 : sorted(d1.listFiles(f -> f.isDirectory() && DIR.matcher(f.getName()).matches()))) {
                for (File f : sorted(d2.listFiles(f -> f.isFile() && FILE.matcher(f.getName()).matches()))) {
                    String name = f.getName();
                    action.accept(d1.getName() + d2.getName() + name.substring(0, name.length() - ".xml".length()));
                }
            }
        }
    }

    private static File[] sorted(File[] files) {
        if (files == null) {
            return new File[0];
        }
        Arrays.sort(files);
        return files;
    }
}
