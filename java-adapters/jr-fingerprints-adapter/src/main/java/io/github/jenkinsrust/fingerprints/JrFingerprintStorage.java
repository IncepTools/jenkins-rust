package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.Functions;
import hudson.model.Fingerprint;
import hudson.model.TaskListener;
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
import java.util.List;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.fingerprints.FingerprintStorage;
import jenkins.fingerprints.FingerprintStorageDescriptor;
import jenkins.model.Jenkins;
import org.jenkinsci.Symbol;
import org.kohsuke.stapler.DataBoundConstructor;

/**
 * Stage 3: jr-fingerprints as the configured JEP-226 fingerprint storage. An administrator selects
 * it in core's <b>Fingerprints</b> section ({@code GlobalFingerprintConfiguration}; JCasC
 * {@code unclassified: fingerprints: storage: jrFingerprintStorage}). It is never selected
 * automatically: until then Jenkins uses its stock file storage, unchanged.
 *
 * <p>Each method is one gRPC call with the configured deadline. What core does around it (checked
 * in {@code hudson.model.Fingerprint}): when another storage than the file storage is configured,
 * {@code Fingerprint.save()} and {@code Fingerprint.delete(id)} also delete the stock file, and
 * {@code Fingerprint.load(id)} moves a fingerprint that this storage does not have from its stock
 * file into this storage (lazy migration).
 *
 * <ul>
 *   <li>{@link #load}: a fingerprint that still has a stock file is reported as missing while
 *       jr-fingerprints is up, so core moves the stock copy in (the stock file is newer than any
 *       shadow copy: every save since the switch deleted it). While jr-fingerprints is unreachable
 *       or the adapter is off, the stock file is served instead (fallback). Otherwise the record is
 *       read from jr-fingerprints; a call failure is an {@link IOException}, never "not found",
 *       because "not found" would make Jenkins start a new fingerprint and lose its history.</li>
 *   <li>{@link #save} and {@link #delete}: a failure is an {@link IOException}. There is no
 *       fallback to the stock file: core deletes the stock copy right after a save to this
 *       storage, so a fallback write would be lost.</li>
 *   <li>{@link #isReady}: from the cached health, never a network call (core calls it while
 *       rendering pages).</li>
 *   <li>{@link #iterateAndCleanupFingerprints}: pages through {@code List}, reads the records of
 *       each page with {@code LoadBatch} ({@link BatchReader}), then for each id loads the
 *       fingerprint through core and calls core's {@link #cleanFingerprint}, so liveness and facet
 *       decisions stay in Jenkins. Core's loads of that id are answered from the batch
 *       ({@link ScanCache}), so a page costs two calls instead of one or two per record. Anything
 *       the batch did not answer is loaded with {@code Load}, as before.</li>
 * </ul>
 *
 * <p>This class has no fields; its class name is saved in core's
 * {@code jenkins.fingerprints.GlobalFingerprintConfiguration.xml}, so it must never change.
 */
public class JrFingerprintStorage extends FingerprintStorage {

    private static final Logger LOGGER = Logger.getLogger(JrFingerprintStorage.class.getName());

    /** Creates the storage (UI and JCasC). */
    @DataBoundConstructor
    public JrFingerprintStorage() {}

    /** @return whether this storage is the configured fingerprint storage */
    public static boolean isSelected() {
        if (Jenkins.getInstanceOrNull() == null) {
            return false;
        }
        try {
            return FingerprintStorage.get() instanceof JrFingerprintStorage;
        } catch (IllegalStateException e) {
            return false; // core's fingerprint configuration not loaded yet (startup)
        }
    }

    /**
     * @return a problem with the selected storage for the administrative monitor, or null when it
     *     is not selected or has none
     */
    @CheckForNull
    static String problem() {
        if (!isSelected()) {
            return null;
        }
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        if (!cfg.isActive()) {
            return "jr-fingerprints is selected as the fingerprint storage, but the adapter is disabled or has no "
                    + "address: fingerprints still in stock files are served from them, all others can't be "
                    + "loaded, and saving fingerprints fails";
        }
        if (cfg.getMode() != Mode.PRIMARY) {
            return "jr-fingerprints is selected as the fingerprint storage while the configured mode is "
                    + cfg.getMode() + ": it is authoritative anyway. Set the mode to PRIMARY, or select the "
                    + "file storage again only after exporting the fingerprints (no export tool exists yet)";
        }
        return null;
    }

    /**
     * The stock file storage. {@code FileFingerprintStorage} itself is
     * {@code @Restricted(NoExternalUse.class)}, so it is only used through this public (deprecated)
     * accessor, as a plain {@link FingerprintStorage}.
     *
     * @return the stock file storage
     */
    @SuppressWarnings("deprecation")
    static @NonNull FingerprintStorage fileStorage() {
        return FingerprintStorage.getFileFingerprintStorage();
    }

    /**
     * The stock file of a fingerprint: {@code $JENKINS_HOME/fingerprints/<id[0..2]>/<id[2..4]>/<id[4..]>.xml}
     * (the on-disk layout of {@code FileFingerprintStorage}, docs/components/fingerprints.md).
     *
     * @param id a valid id
     * @return the file
     */
    static @NonNull File stockFile(@NonNull String id) {
        return new File(Jenkins.get().getRootDir(),
                "fingerprints/" + id.substring(0, 2) + '/' + id.substring(2, 4) + '/' + id.substring(4) + ".xml");
    }

    private static boolean usable() {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        return cfg.isActive() && FingerprintsConnection.get().isUpForDecision();
    }

    private static IOException failure(String what, String id, StatusRuntimeException e) {
        String detail = GrpcChannels.describe(e, JrFingerprintsConfiguration.get().isTlsEnabled(), FingerprintsConnection.SERVICE);
        return new IOException(what + " fingerprint " + id + " in jr-fingerprints failed: " + detail, e);
    }

    private static void requireActive(String what, String id) throws IOException {
        if (!JrFingerprintsConfiguration.get().isActive()) {
            throw new IOException("can't " + what + " fingerprint " + id + ": jr-fingerprints is the selected "
                    + "fingerprint storage, but the jr-fingerprints adapter is disabled or has no address");
        }
    }

    @Override
    public void save(Fingerprint fp) throws IOException {
        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r = FingerprintRecords.encode(fp);
        requireActive("save", r.getId());
        try {
            FingerprintsConnection.get().blocking().save(SaveRequest.newBuilder().setFingerprint(r).build());
        } catch (StatusRuntimeException e) {
            throw failure("Saving", r.getId(), e);
        } finally {
            ScanCache.wrote(r.getId());
        }
    }

    @Override
    @CheckForNull
    public Fingerprint load(String id) throws IOException {
        if (!FingerprintRecords.isValidId(id)) {
            return null; // the stock storage also finds nothing for a malformed id
        }
        if (stockFile(id).isFile()) {
            if (usable()) {
                return null; // core loads the stock file, saves it here and deletes the file
            }
            LOGGER.log(Level.FINE, "jr-fingerprints unavailable: serving fingerprint {0} from its stock file", id);
            return fileStorage().load(id);
        }
        requireActive("load", id);
        LoadBatchResult batched = ScanCache.lookup(id);
        if (batched != null) {
            return batched.getFound() ? FingerprintRecords.decode(batched.getFingerprint()) : null;
        }
        LoadResponse resp;
        try {
            resp = FingerprintsConnection.get().blocking().load(LoadRequest.newBuilder().setId(id).build());
        } catch (StatusRuntimeException e) {
            throw failure("Loading", id, e);
        }
        return resp.getFound() ? FingerprintRecords.decode(resp.getFingerprint()) : null;
    }

    @Override
    public void delete(String id) throws IOException {
        if (!FingerprintRecords.isValidId(id)) {
            return;
        }
        requireActive("delete", id);
        try {
            FingerprintsConnection.get().blocking().delete(DeleteRequest.newBuilder().setId(id).build());
        } catch (StatusRuntimeException e) {
            throw failure("Deleting", id, e);
        } finally {
            ScanCache.wrote(id);
        }
    }

    @Override
    public boolean isReady() {
        return usable() || fileStorage().isReady();
    }

    /**
     * Core's periodic cleanup ({@code FingerprintCleanupThread}). Per id, exactly what core does for
     * any storage: {@code Fingerprint.load(id)}, then {@link #cleanFingerprint}, which deletes a
     * dead fingerprint or trims the instance from {@code Jenkins._getFingerprint}. Only where the
     * records come from changes: one {@code LoadBatch} per page instead of a {@code Load} per load.
     */
    @Override
    public void iterateAndCleanupFingerprints(TaskListener taskListener) {
        if (!JrFingerprintsConfiguration.get().isActive()) {
            taskListener.error("jr-fingerprints adapter is disabled or has no address: fingerprint cleanup skipped");
            return;
        }
        int[] cleaned = {0};
        String token = "";
        BatchReader reader = new BatchReader();
        ScanCache.begin();
        try {
            do {
                ListResponse page = FingerprintsConnection.get().blocking()
                        .list(ListRequest.newBuilder().setPageToken(token).build());
                List<String> ids = new ArrayList<>(page.getIdsCount());
                for (String id : page.getIdsList()) {
                    if (FingerprintRecords.isValidId(id)) {
                        ids.add(id);
                    } else {
                        cleanOne(id, null, 0, taskListener, cleaned); // as before: core finds nothing
                    }
                }
                reader.forEach(ids, (id, result, before) -> cleanOne(id, result, before, taskListener, cleaned));
                token = page.getNextPageToken();
            } while (!token.isEmpty());
        } catch (StatusRuntimeException e) {
            taskListener.error("Listing fingerprints in jr-fingerprints failed: " + GrpcChannels.describe(e,
                    JrFingerprintsConfiguration.get().isTlsEnabled(), FingerprintsConnection.SERVICE));
        } finally {
            ScanCache.end();
        }
        if (reader.disabledBecause() != null) {
            taskListener.getLogger().println("jr-fingerprints: " + reader.disabledBecause()
                    + "; the rest was read one record per call");
        }
        LOGGER.log(Level.FINE, "fingerprint cleanup made {0} LoadBatch calls", reader.calls());
        taskListener.getLogger().println("Cleaned up " + cleaned[0] + " records");
    }

    private void cleanOne(String id, @CheckForNull LoadBatchResult result, long before, TaskListener taskListener,
            int[] cleaned) {
        if (result != null) {
            ScanCache.serve(id, result, before);
        }
        try {
            Fingerprint fp = Fingerprint.load(id);
            if (fp != null && cleanFingerprint(fp, taskListener)) {
                cleaned[0]++;
            }
        } catch (IOException | RuntimeException e) {
            Functions.printStackTrace(e, taskListener.error("Failed to process " + id));
        } finally {
            ScanCache.clear();
        }
    }

    /** Descriptor: the entry in core's fingerprint storage list. */
    @Extension
    @Symbol("jrFingerprintStorage")
    public static class DescriptorImpl extends FingerprintStorageDescriptor {

        @NonNull
        @Override
        public String getDisplayName() {
            return "jr-fingerprints (Jenkins Rust service)";
        }
    }
}
