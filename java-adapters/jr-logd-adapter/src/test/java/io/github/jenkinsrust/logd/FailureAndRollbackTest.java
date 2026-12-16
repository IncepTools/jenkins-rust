package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.ExtensionList;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.nio.file.Files;
import java.util.function.BooleanSupplier;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.jenkinsci.plugins.workflow.test.steps.SemaphoreStep;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/** Spill and replay while jr-logd is down, stage 2 compared reads, and automatic rollback. */
@WithJenkins
class FailureAndRollbackTest {

    private JenkinsRule j;
    private FakeLogService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeLogService();
        fake.start();
        TestTuning.fast();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
        LogdConnection.get().close();
        TestTuning.restore();
    }

    private void enable(Mode mode) {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(mode);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
        assertTrue(LogdConnection.get().isUp());
    }

    private static void await(String what, BooleanSupplier cond) throws InterruptedException {
        long end = System.currentTimeMillis() + 60_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; stats: " + ShadowStats.get());
            }
            Thread.sleep(50);
        }
    }

    private static byte[] stockBytes(WorkflowRun b) throws Exception {
        return Files.readAllBytes(new File(b.getRootDir(), "log").toPath());
    }

    private static byte[] rawLog(WorkflowRun b) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        b.getLogText().writeRawLogTo(0, out);
        return out.toByteArray();
    }

    private WorkflowRun simpleBuild(String name) throws Exception {
        WorkflowJob p = j.createProject(WorkflowJob.class, name);
        p.setDefinition(new CpsFlowDefinition("echo 'hello'; echo 'bye'", true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        await("finalized", () -> !b.isLogUpdated());
        return b;
    }

    private static LogdMigrationMonitor monitor() {
        return ExtensionList.lookupSingleton(LogdMigrationMonitor.class);
    }

    @Test
    void outageMidBuildSpillsThenReplaysToAnExactCopy() throws Exception {
        enable(Mode.SHADOW);
        long matched = ShadowStats.get().getMatched();
        long mismatchedBefore = ShadowStats.get().getMismatched();
        long spilled = ShadowStats.get().getSpilledBytes();
        long replayed = ShadowStats.get().getReplayedBytes();

        WorkflowJob p = j.createProject(WorkflowJob.class, "outage");
        p.setDefinition(new CpsFlowDefinition("""
                echo 'before the outage'
                semaphore 'down'
                for (int i = 0; i < 200; i++) { echo "during the outage, line ${i} \\u00e9" }
                semaphore 'up'
                echo 'after the outage'
                """, true));
        WorkflowRun b = p.scheduleBuild2(0).waitForStart();
        SemaphoreStep.waitForStart("down/1", b);
        await("first bytes stored", () -> {
            byte[] got = fake.bytesOf("outage", 1);
            return got != null && got.length > 0;
        });
        fake.down = true;
        SemaphoreStep.success("down/1", null);
        SemaphoreStep.waitForStart("up/1", b);
        await("bytes spilled", () -> ShadowStats.get().getSpilledBytes() > spilled);
        assertTrue(new File(b.getRootDir(), ShadowSession.SPILL_FILE).isFile(), "spill file in the build directory");
        // The build is not blocked by the outage.
        assertTrue(b.isBuilding());

        fake.down = false;
        SemaphoreStep.success("up/1", null);
        j.assertBuildStatusSuccess(j.waitForCompletion(b));
        await("verified after replay", () -> ShadowStats.get().getMatched() > matched);

        assertTrue(ShadowStats.get().getReplayedBytes() > replayed, "spilled bytes replayed");
        assertArrayEquals(stockBytes(b), fake.bytesOf("outage", 1), "copy is byte-identical after replay");
        assertArrayEquals(stockBytes(b), rawLog(b));
        assertFalse(new File(b.getRootDir(), ShadowSession.SPILL_FILE).exists(), "spill file deleted");
        assertEquals(mismatchedBefore, ShadowStats.get().getMismatched());
    }

    @Test
    void spillLimitAbandonsTheCopyButNotTheBuild() throws Exception {
        enable(Mode.SHADOW);
        ShadowSession.maxSpillBytes = 16;
        fake.failAppend = true;
        long incomplete = ShadowStats.get().getIncomplete();

        WorkflowRun b = simpleBuild("limit");
        await("copy abandoned", () -> ShadowStats.get().getIncomplete() > incomplete);
        j.assertLogContains("bye", b);
        assertArrayEquals(stockBytes(b), rawLog(b));
        assertFalse(new File(b.getRootDir(), ShadowSession.SPILL_FILE).exists(), "spill file removed");
    }

    @Test
    void verifyModeComparesReadsInTheBackground() throws Exception {
        enable(Mode.VERIFY);
        long matched = ShadowStats.get().getMatched();
        WorkflowRun b = simpleBuild("verify");
        await("verification", () -> ShadowStats.get().getMatched() > matched);
        assertTrue(new File(b.getRootDir(), VerifiedMarker.FILE_NAME).isFile());
        assertInstanceOf(VerifyingReadStorage.class, LogStorage.of(b.asFlowExecutionOwner()));

        long compared = ShadowStats.get().getComparedReads();
        long readMismatchesBefore = ShadowStats.get().getReadMismatches();
        int reads = fake.reads.get();
        assertArrayEquals(stockBytes(b), rawLog(b), "users still get the stock log");
        await("compared read", () -> ShadowStats.get().getComparedReads() > compared);
        assertTrue(fake.reads.get() > reads);
        assertEquals(readMismatchesBefore, ShadowStats.get().getReadMismatches());
        assertFalse(monitor().isActivated());
        assertEquals(Mode.VERIFY, JrLogdConfiguration.get().getEffectiveMode());
    }

    @Test
    void compareMismatchInVerifyRollsBackToShadowAndShowsMonitor() throws Exception {
        enable(Mode.VERIFY);
        long matched = ShadowStats.get().getMatched();
        WorkflowRun b = simpleBuild("verify-bad");
        await("verification", () -> ShadowStats.get().getMatched() > matched);

        fake.corruptReads = true;
        long readMismatchesBefore = ShadowStats.get().getReadMismatches();
        rawLog(b);
        await("read mismatch", () -> ShadowStats.get().getReadMismatches() > readMismatchesBefore);

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        await("rollback", () -> cfg.getEffectiveMode() == Mode.SHADOW);
        assertEquals(Mode.VERIFY, cfg.getMode(), "configured mode is kept");
        assertNotNull(cfg.getRollbackReason());
        assertTrue(cfg.getRollbackReason().contains("VERIFY to SHADOW"), cfg.getRollbackReason());
        assertTrue(monitor().isActivated());
        assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()),
                "stock reads only after the rollback");
    }

    @Test
    void copyMismatchInPrimaryRollsBackReadsToStockUntilReset() throws Exception {
        enable(Mode.PRIMARY);
        long matched = ShadowStats.get().getMatched();
        WorkflowRun good = simpleBuild("primary");
        await("verification", () -> ShadowStats.get().getMatched() > matched);
        assertInstanceOf(PrimaryReadStorage.class, LogStorage.of(good.asFlowExecutionOwner()));
        assertFalse(monitor().isActivated());

        // The next copy comes back different at build end: a mismatch.
        fake.corruptReads = true;
        long mismatched = ShadowStats.get().getMismatched();
        WorkflowRun bad = simpleBuild("primary-bad");
        await("mismatch", () -> ShadowStats.get().getMismatched() > mismatched);
        assertFalse(new File(bad.getRootDir(), VerifiedMarker.FILE_NAME).exists());

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        await("rollback", () -> cfg.getEffectiveMode() == Mode.VERIFY);
        assertEquals(Mode.PRIMARY, cfg.getMode(), "configured mode is kept");
        assertTrue(cfg.getRollbackReason().contains("PRIMARY to VERIFY"), cfg.getRollbackReason());
        assertTrue(monitor().isActivated());
        // Even the verified build is no longer read from jr-logd.
        assertFalse(LogStorage.of(good.asFlowExecutionOwner()) instanceof PrimaryReadStorage);
        fake.corruptReads = false;
        assertArrayEquals(stockBytes(good), rawLog(good));

        // The rollback survives a configuration reload.
        cfg.load();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());

        // An administrator resets it from the monitor.
        monitor().reset();
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode());
        assertNull(cfg.getRollbackReason());
        assertFalse(monitor().isActivated());
        assertInstanceOf(PrimaryReadStorage.class, LogStorage.of(good.asFlowExecutionOwner()));
    }

    @Test
    void incompleteRateShowsMonitorWithoutRollbackWhenDisabled() throws Exception {
        enable(Mode.PRIMARY);
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAutoRollback(false);
        cfg.setMinBuildsForRates(1);
        cfg.setIncompleteThresholdPercent(0);
        ShadowSession.maxSpillBytes = 16;
        fake.failAppend = true;
        long incomplete = ShadowStats.get().getIncomplete();

        simpleBuild("incomplete");
        await("copy abandoned", () -> ShadowStats.get().getIncomplete() > incomplete);
        assertTrue(monitor().isActivated(), "monitor appears");
        assertNotNull(MigrationGuard.get().getThresholdProblem());
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode(), "no rollback when it is turned off");
        assertNull(cfg.getRollbackReason());
    }
}
