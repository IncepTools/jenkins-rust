package io.github.jenkinsrust.fingerprints;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.ExtensionList;
import hudson.Util;
import hudson.model.Fingerprint;
import hudson.model.Run;
import hudson.util.StreamTaskListener;
import io.github.jenkinsrust.common.ServiceHealth;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadRequest;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.function.BooleanSupplier;
import jenkins.fingerprints.FingerprintStorage;
import jenkins.fingerprints.GlobalFingerprintConfiguration;
import jenkins.model.Jenkins;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

@WithJenkins
class FingerprintsAdapterTest {

    private JenkinsRule j;
    private FakeFingerprintService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeFingerprintService();
        fake.start();
        MigrationGuard.get().reset();
    }

    @AfterEach
    void tearDown() throws Exception {
        ShadowCopier.get().awaitIdle(10_000);
        fake.stop();
        FingerprintsConnection.get().close();
        MigrationGuard.get().reset();
    }

    private void enable(Mode mode) {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(mode);
        cfg.setEnabled(true);
        FingerprintsConnection.get().probe();
        assertTrue(FingerprintsConnection.get().isUp(), FingerprintsConnection.get().describeHealth());
    }

    private static void select() {
        GlobalFingerprintConfiguration.get().setStorage(new JrFingerprintStorage());
        assertTrue(JrFingerprintStorage.isSelected());
    }

    private static Fingerprint create(String seed) throws IOException {
        return Jenkins.get().getFingerprintMap().getOrCreate((Run<?, ?>) null, seed + ".jar", Util.getDigestOf(seed));
    }

    private static void idle() throws InterruptedException {
        assertTrue(ShadowCopier.get().awaitIdle(30_000), "copier idle: " + ShadowCopier.get());
    }

    private static void await(String what, BooleanSupplier cond) throws InterruptedException {
        long end = System.currentTimeMillis() + 30_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; " + ShadowCopier.get());
            }
            Thread.sleep(20);
        }
    }

    private static FingerprintsMigrationMonitor monitor() {
        return ExtensionList.lookupSingleton(FingerprintsMigrationMonitor.class);
    }

    private static String xml(Fingerprint fp) {
        return Fingerprint.getXStream().toXML(fp);
    }

    // ---------------------------------------------------------------- off by default

    @Test
    void offByDefaultChangesNothing() throws Exception {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        assertFalse(cfg.isEnabled());
        assertEquals(Mode.SHADOW, cfg.getMode());
        assertFalse(JrFingerprintStorage.isSelected());
        assertEquals("jenkins.fingerprints.FileFingerprintStorage", FingerprintStorage.get().getClass().getName());

        Fingerprint fp = create("off");
        fp.add("job", 1);
        fp.getPersistedFacets().add(new TestFacet(fp, 1L, "d", false));
        idle();
        assertEquals(0, fake.calls.get(), "no call to jr-fingerprints while off");
        assertTrue(JrFingerprintStorage.stockFile(fp.getHashString()).isFile());
        assertEquals(xml(fp), xml(Fingerprint.load(fp.getHashString())));
        assertNull(FingerprintSync.run(StreamTaskListener.fromStdout()));
        assertFalse(monitor().isActivated());
        assertTrue(FingerprintsConnection.get().describeHealth().startsWith(ServiceHealth.UNKNOWN.name()));
    }

    // ---------------------------------------------------------------- stage 1 and 2

    @Test
    void shadowCopiesEverySaveAndReadsStayStock() throws Exception {
        enable(Mode.SHADOW);
        long verified = ShadowCopier.get().verified();
        Fingerprint fp = create("shadow");
        fp.add("job", 1);
        fp.add("job", 2);
        fp.getPersistedFacets().add(new TestFacet(fp, 1L, "facet data", false));
        idle();
        String id = fp.getHashString();
        assertEquals(FingerprintRecords.encode(fp), fake.records.get(id));
        assertTrue(ShadowCopier.get().verified() > verified);
        assertTrue(JrFingerprintStorage.stockFile(id).isFile(), "stock copy kept");
        assertFalse(JrFingerprintStorage.isSelected(), "core configuration untouched");

        // Reads are stock: they work with jr-fingerprints down.
        fake.down = true;
        assertEquals(xml(fp), xml(Fingerprint.load(id)));
        assertFalse(monitor().isActivated());
    }

    @Test
    void shadowSkipsWhileDownAndSyncCatchesUp() throws Exception {
        enable(Mode.SHADOW);
        fake.down = true;
        FingerprintsConnection.get().probe();
        assertFalse(FingerprintsConnection.get().isUp());
        long skipped = ShadowCopier.get().skipped();
        Fingerprint fp = create("down");
        fp.add("job", 5);
        idle();
        assertTrue(ShadowCopier.get().skipped() > skipped);
        assertTrue(fake.records.isEmpty());
        assertNull(MigrationGuard.get().getThresholdProblem(), "an outage is not a failed copy");

        fake.down = false;
        FingerprintsConnection.get().probe();
        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.copied, r.toString());
        assertEquals(FingerprintRecords.encode(fp), fake.records.get(fp.getHashString()));
    }

    @Test
    void syncBackfillsOldFingerprintsAndRemovesDeletedOnes() throws Exception {
        Fingerprint a = create("a");
        Fingerprint b = create("b");
        Fingerprint c = create("c");
        c.getPersistedFacets().add(new TestFacet(c, 2L, "c", false));
        enable(Mode.SHADOW);
        assertTrue(fake.records.isEmpty());

        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(3, r.stock, r.toString());
        assertEquals(3, r.copied, r.toString());
        for (Fingerprint fp : new Fingerprint[] {a, b, c}) {
            assertEquals(FingerprintRecords.encode(fp), fake.records.get(fp.getHashString()));
        }

        // The stock storage deletes b; no listener sees it; the next sync removes the copy.
        Fingerprint.delete(b.getHashString());
        r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(2, r.equal, r.toString());
        assertEquals(1, r.orphansDeleted, r.toString());
        assertFalse(fake.records.containsKey(b.getHashString()));
        assertTrue(JrFingerprintStorage.stockFile(a.getHashString()).isFile(), "sync never changes stock files");
    }

    @Test
    void verifyMismatchRollsBackOneStageAndResetRestores() throws Exception {
        enable(Mode.VERIFY);
        fake.corruptLoads = true;
        create("mismatch").add("job", 1);
        await("rollback", () -> JrFingerprintsConfiguration.get().getRolledBackTo() != null);
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        assertEquals(Mode.VERIFY, cfg.getMode());
        assertTrue(cfg.getRollbackReason().contains("Rolled back from VERIFY to SHADOW"), cfg.getRollbackReason());
        assertTrue(monitor().isActivated());

        fake.corruptLoads = false;
        idle();
        monitor().reset();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());
        assertNull(cfg.getRolledBackTo());
        assertFalse(monitor().isActivated());
    }

    @Test
    void verifySyncComparesAndCountsDifferences() throws Exception {
        enable(Mode.VERIFY);
        Fingerprint fp = create("compare");
        fp.add("job", 3);
        idle();
        String id = fp.getHashString();
        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.equal, r.toString());
        assertNull(JrFingerprintsConfiguration.get().getRolledBackTo());

        // jr-fingerprints holds something else than the stock file.
        fake.records.put(id, fake.records.get(id).toBuilder().setFileName("tampered").build());
        r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.repaired, r.toString());
        assertEquals(FingerprintRecords.encode(fp), fake.records.get(id), "copied again from stock");
        assertEquals(Mode.SHADOW, JrFingerprintsConfiguration.get().getEffectiveMode(), "any stage 2 mismatch rolls back");
        assertTrue(monitor().isActivated());
    }

    @Test
    void shadowSyncRepairsWithoutCountingComparisons() throws Exception {
        enable(Mode.SHADOW);
        Fingerprint fp = create("repair");
        idle();
        String id = fp.getHashString();
        fake.records.put(id, fake.records.get(id).toBuilder().setTimestampMillis(1).build());
        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.repaired, r.toString());
        assertNull(MigrationGuard.get().getThresholdProblem());
    }

    // ---------------------------------------------------------------- stage 3

    @Test
    void primaryStoresInJrFingerprintsAndCoreReadsItBack() throws Exception {
        enable(Mode.PRIMARY);
        select();
        Fingerprint fp = create("primary");
        fp.add("folder/job", 4);
        fp.getPersistedFacets().add(new TestFacet(fp, 9L, "kept", true));
        String id = fp.getHashString();
        assertEquals(FingerprintRecords.encode(fp), fake.records.get(id));
        assertFalse(JrFingerprintStorage.stockFile(id).exists(), "no stock file once selected");

        Fingerprint loaded = Fingerprint.load(id);
        assertEquals(xml(fp), xml(loaded));
        assertEquals("kept", loaded.getFacet(TestFacet.class).getData());
        assertTrue(loaded.getFacet(TestFacet.class).getFingerprint() == loaded, "core set the facet owner");
        assertTrue(FingerprintStorage.get().isReady());

        Fingerprint.delete(id);
        assertFalse(fake.records.containsKey(id));
        assertNull(Fingerprint.load(id));
    }

    @Test
    void primaryMovesStockFingerprintsLazilyAndBySync() throws Exception {
        Fingerprint a = create("lazy-a");
        a.add("job", 1);
        Fingerprint b = create("lazy-b");
        b.getPersistedFacets().add(new TestFacet(b, 3L, "b", false));
        // A stale shadow copy of a: the stock file must win.
        enable(Mode.SHADOW);
        FingerprintSync.run(StreamTaskListener.fromStdout());
        fake.records.put(a.getHashString(), fake.records.get(a.getHashString()).toBuilder().setFileName("stale").build());

        JrFingerprintsConfiguration.get().setMode(Mode.PRIMARY);
        select();
        Fingerprint la = Fingerprint.load(a.getHashString());
        assertEquals(xml(a), xml(la));
        assertEquals(FingerprintRecords.encode(a), fake.records.get(a.getHashString()));
        assertFalse(JrFingerprintStorage.stockFile(a.getHashString()).exists(), "core deleted the stock file");

        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.migrated, r.toString());
        assertEquals(FingerprintRecords.encode(b), fake.records.get(b.getHashString()));
        assertFalse(JrFingerprintStorage.stockFile(b.getHashString()).exists());
    }

    /**
     * A sync that runs before the first health probe (right after Jenkins starts) waits for that
     * probe. It used to see UNKNOWN as "down" and skip every stock file: in the S benchmark on
     * Jenkins 2.595 all 10,800, until someone pressed Sync now.
     */
    @Test
    void syncBeforeTheFirstProbeWaitsForItAndMigrates() throws Exception {
        Fingerprint a = create("start-a");
        a.add("job", 1);
        Fingerprint b = create("start-b");
        b.add("job", 2);
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.PRIMARY);
        cfg.setEnabled(true); // no probe: the state right after a restart
        select();
        assertFalse(FingerprintsConnection.get().isHealthKnown(), FingerprintsConnection.get().describeHealth());

        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(2, r.migrated, r.toString());
        assertEquals(0, r.skipped, r.toString());
        assertNull(r.aborted, r.toString());
        assertFalse(JrFingerprintStorage.stockFile(a.getHashString()).exists());
        assertFalse(JrFingerprintStorage.stockFile(b.getHashString()).exists());
        assertEquals(FingerprintRecords.encode(b), fake.records.get(b.getHashString()));
    }

    /** A sync while jr-fingerprints is known to be down does nothing, says so, and the next one works. */
    @Test
    void syncWhileDownIsSkippedVisiblyAndTheNextOneMigrates() throws Exception {
        Fingerprint a = create("down-a");
        enable(Mode.PRIMARY);
        select();
        fake.down = true;
        FingerprintsConnection.get().probe();
        assertTrue(FingerprintsConnection.get().describeHealth().startsWith("DOWN"));
        int calls = fake.calls.get();

        FingerprintSync.Result r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertNotNull(r.aborted, r.toString());
        assertTrue(r.aborted.contains("not up") && r.aborted.contains("DOWN"), r.aborted);
        assertEquals(0, r.migrated + r.skipped, r.toString());
        assertTrue(FingerprintSync.lastResult().contains("not run"), FingerprintSync.lastResult());
        assertTrue(JrFingerprintStorage.stockFile(a.getHashString()).isFile(), "the stock file stays the truth");
        assertEquals(calls, fake.calls.get(), "no fingerprint call while known to be down");

        fake.down = false;
        FingerprintsConnection.get().probe();
        r = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, r.migrated, r.toString());
        assertFalse(JrFingerprintStorage.stockFile(a.getHashString()).exists());
    }

    @Test
    void primaryFallsBackToStockFilesAndFailsLoudlyOtherwise() throws Exception {
        Fingerprint stockOnly = create("stock-only");
        enable(Mode.PRIMARY);
        select();
        Fingerprint rustOnly = create("rust-only");
        assertNotNull(fake.records.get(rustOnly.getHashString()));

        fake.down = true;
        FingerprintsConnection.get().probe();
        assertFalse(FingerprintsConnection.get().isUp());

        Fingerprint served = Fingerprint.load(stockOnly.getHashString());
        assertEquals(xml(stockOnly), xml(served));
        assertTrue(JrFingerprintStorage.stockFile(stockOnly.getHashString()).isFile(), "not moved while down");

        IOException e = assertThrows(IOException.class, () -> Fingerprint.load(rustOnly.getHashString()));
        assertTrue(e.getMessage().contains("jr-fingerprints"), e.getMessage());
        assertThrows(IOException.class, () -> rustOnly.add("job", 9));
        assertTrue(FingerprintStorage.get().isReady(), "stock files still hold data");
    }

    @Test
    void primaryCleanupDeletesDeadFingerprintsAndKeepsBlockedOnes() throws Exception {
        enable(Mode.PRIMARY);
        select();
        String[] dead = new String[3];
        for (int i = 0; i < dead.length; i++) {
            Fingerprint fp = create("dead-" + i);
            fp.add("no-such-job", 1);
            dead[i] = fp.getHashString();
        }
        Fingerprint blocked = create("blocked");
        blocked.add("no-such-job", 2);
        blocked.getPersistedFacets().add(new TestFacet(blocked, 4L, "blocks", true));
        assertEquals(4, fake.records.size());

        ByteArrayOutputStream log = new ByteArrayOutputStream();
        FingerprintStorage.get().iterateAndCleanupFingerprints(new StreamTaskListener(log, StandardCharsets.UTF_8));
        String out = log.toString(StandardCharsets.UTF_8);
        for (String id : dead) {
            assertFalse(fake.records.containsKey(id), out);
        }
        assertTrue(fake.records.containsKey(blocked.getHashString()), out);
        assertTrue(out.contains("Cleaned up"), out);
    }

    @Test
    void selectedWhileDisabledFailsSavesAndWarns() throws Exception {
        select();
        assertThrows(IOException.class, () -> create("disabled"));
        assertEquals(0, fake.calls.get());
        assertTrue(monitor().isActivated());
        assertTrue(monitor().getStorageProblem().contains("disabled"), monitor().getStorageProblem());
    }

    @Test
    void noAutomaticRollbackOnceSelected() throws Exception {
        enable(Mode.PRIMARY);
        select();
        MigrationGuard.get().recordMismatch(Util.getDigestOf("x"), "test mismatch");
        assertEquals(Mode.PRIMARY, JrFingerprintsConfiguration.get().getEffectiveMode());
        assertNull(JrFingerprintsConfiguration.get().getRolledBackTo());
        assertNotNull(MigrationGuard.get().getThresholdProblem());
        assertTrue(monitor().isActivated());
        assertNull(monitor().getStorageProblem());
    }

    @Test
    void primaryBeforeSelectionBehavesAsVerify() throws Exception {
        enable(Mode.PRIMARY);
        Fingerprint fp = create("not-yet");
        idle();
        assertTrue(JrFingerprintStorage.stockFile(fp.getHashString()).isFile());
        assertEquals(FingerprintRecords.encode(fp), fake.records.get(fp.getHashString()));
        fake.records.put(fp.getHashString(), fake.records.get(fp.getHashString()).toBuilder().setFileName("x").build());
        FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(Mode.VERIFY, JrFingerprintsConfiguration.get().getEffectiveMode());
        assertInstanceOf(String.class, JrFingerprintsConfiguration.get().getRollbackReason());
    }

    /** Three loads that the service fails, then the periodic trigger check. */
    private void failLoads() {
        fake.down = true;
        for (int i = 0; i < 3; i++) {
            assertThrows(StatusRuntimeException.class,
                    () -> FingerprintsConnection.get().blocking().load(LoadRequest.newBuilder().setId("x").build()));
        }
        FingerprintsConnection.get().probe();
        ExtensionList.lookupSingleton(FingerprintsHealthProbe.class).checkRollbackTriggers();
    }

    /** §10.3 error-rate trigger: failed calls drop the adapter one stage. */
    @Test
    void serviceErrorRateRollsBackOneStage() throws Exception {
        enable(Mode.VERIFY);
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setMinCallsForServiceRates(3);
        failLoads();
        assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from VERIFY to SHADOW: service error rate "),
                cfg.getRollbackReason());
        assertTrue(cfg.getRollbackReason().contains("last error: jr-fingerprints not reachable"), cfg.getRollbackReason());
        assertTrue(ExtensionList.lookupSingleton(FingerprintsMigrationMonitor.class).isActivated());
    }

    /**
     * Once jr-fingerprints is the selected storage it holds the only copy, so the error-rate trigger
     * only warns: dropping the stage would hide migrated fingerprints.
     */
    @Test
    void serviceErrorRateNeverRollsBackTheSelectedStorage() throws Exception {
        enable(Mode.PRIMARY);
        select();
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setMinCallsForServiceRates(3);
        failLoads();
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode());
        assertTrue(JrFingerprintStorage.isSelected());
        assertNotNull(MigrationGuard.get().getThresholdProblem());
        assertTrue(ExtensionList.lookupSingleton(FingerprintsMigrationMonitor.class).isActivated());
        fake.down = false;
    }
}
