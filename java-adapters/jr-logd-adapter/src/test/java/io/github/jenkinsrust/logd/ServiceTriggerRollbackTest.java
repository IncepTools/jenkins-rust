package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.ExtensionList;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.nio.file.Files;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * The service rollback triggers of docs/10-migration-plan.md §10.3 in the jr-logd adapter: error
 * rate (here a service that is down), p99 latency and version mismatch.
 */
@WithJenkins
class ServiceTriggerRollbackTest {

    private static final long PROBE_INTERVAL = TimeUnit.SECONDS.toNanos(30);

    private JenkinsRule j;
    private FakeLogService fake;
    /** Added to the real clock of the trigger windows. */
    private final AtomicLong offset = new AtomicLong();

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeLogService();
        fake.start();
        LogdConnection.clock = () -> System.nanoTime() + offset.get();
        TestTuning.fast();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
        LogdConnection.get().close();
        LogdConnection.clock = System::nanoTime;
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

    /** What the periodic health probe does every 30 seconds. */
    private static void probeCycle() {
        LogdConnection.get().probe();
        ExtensionList.lookupSingleton(LogdHealthProbe.class).checkRollbackTriggers();
    }

    private static LogdMigrationMonitor monitor() {
        return ExtensionList.lookupSingleton(LogdMigrationMonitor.class);
    }

    private static byte[] rawLog(WorkflowRun b) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        b.getLogText().writeRawLogTo(0, out);
        return out.toByteArray();
    }

    @Test
    void serviceDownRollsBackOneStagePerWindowAndKeepsTheLog() throws Exception {
        enable(Mode.PRIMARY);
        WorkflowJob p = j.createProject(WorkflowJob.class, "down");
        p.setDefinition(new CpsFlowDefinition("echo 'hello'", true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        long end = System.currentTimeMillis() + 60_000;
        while (!new File(b.getRootDir(), VerifiedMarker.FILE_NAME).isFile()) {
            assertTrue(System.currentTimeMillis() < end, "copy verified");
            Thread.sleep(50);
        }
        byte[] stock = Files.readAllBytes(new File(b.getRootDir(), "log").toPath());

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        fake.down = true;
        // Ten probes 30 s apart: every one fails, far fewer than the 100 calls the rate needs,
        // and less than a whole 5-minute window.
        for (int i = 0; i < 10; i++) {
            probeCycle();
            assertEquals(Mode.PRIMARY, cfg.getEffectiveMode(), "probe " + i);
            offset.addAndGet(PROBE_INTERVAL);
        }
        // 5 minutes of nothing but failures: the error rate is 100 %.
        probeCycle();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());
        assertEquals(Mode.PRIMARY, cfg.getMode(), "configured mode is kept");
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from PRIMARY to VERIFY: service error rate 100 % "
                + "over the last 5 min: jr-logd failed every call"), cfg.getRollbackReason());
        assertTrue(monitor().isActivated());
        // Nothing was lost: users read the stock log, which was always written.
        assertArrayEquals(stock, rawLog(b));

        // The lower stage needs a whole window of its own evidence before it drops again.
        for (int i = 0; i < 9; i++) {
            offset.addAndGet(PROBE_INTERVAL);
            probeCycle();
            assertEquals(Mode.VERIFY, cfg.getEffectiveMode(), "held off, probe " + i);
        }
        offset.addAndGet(2 * PROBE_INTERVAL);
        probeCycle();
        assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from VERIFY to SHADOW: service error rate 100 %"),
                cfg.getRollbackReason());

        // At the lowest stage only the monitor shows it, after another whole window of failures.
        for (int i = 0; i < 11; i++) {
            offset.addAndGet(PROBE_INTERVAL);
            probeCycle();
            assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        }
        assertNotNull(MigrationGuard.get().getThresholdProblem());

        // Recovery does not move the stage up: an administrator does.
        fake.down = false;
        probeCycle();
        assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        monitor().reset();
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode());
        assertNull(cfg.getRollbackReason());
        assertFalse(monitor().isActivated());
        assertArrayEquals(stock, rawLog(b));
    }

    @Test
    void slowServiceRollsBackOnP99Latency() throws Exception {
        enable(Mode.PRIMARY);
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setLatencyBudgetMillis(1);
        cfg.setMinCallsForServiceRates(5);
        StatRequest req = StatRequest.newBuilder().setBuild(BuildRef.newBuilder().setJob("slow").setNumber(1)).build();
        for (int i = 0; i < 4; i++) {
            LogdConnection.get().blocking().stat(req);
        }
        assertNull(MigrationGuard.get().getThresholdProblem(), "fast calls");
        fake.statDelayMillis = 20;
        for (int i = 0; i < 4; i++) {
            LogdConnection.get().blocking().stat(req);
            offset.addAndGet(PROBE_INTERVAL); // a sustained regression: slow calls in separate intervals
        }
        // 4 of 8 calls took 20 ms, above 2 × the 1 ms budget, in 4 separate 30 s intervals.
        probeCycle();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());
        assertTrue(cfg.getRollbackReason().contains("p99 latency is above 2 ms (2 × the 1 ms budget): "),
                cfg.getRollbackReason());
        assertTrue(monitor().isActivated());
        assertTrue(cfg.getServiceCalls().contains("timed calls took longer than 2 ms"), cfg.getServiceCalls());
    }

    @Test
    void readsAreJudgedAgainstTheBulkBudgetNotTheControlBudget() throws Exception {
        enable(Mode.PRIMARY);
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setLatencyBudgetMillis(1); // control limit 2 ms
        cfg.setBulkLatencyBudgetMillis(200); // bulk limit 400 ms
        cfg.setMinCallsForServiceRates(5);
        BuildRef build = BuildRef.newBuilder().setJob("bulk").setNumber(1).build();
        fake.logs.put(FakeLogService.key(build), new FakeLogService.Log());
        ReadRequest req = ReadRequest.newBuilder().setBuild(build).setLimit(ShadowSession.READ_PAGE_BYTES).build();
        fake.readDelayMillis = 20;
        for (int i = 0; i < 6; i++) {
            LogdConnection.get().blocking().read(req);
            offset.addAndGet(PROBE_INTERVAL);
        }
        // 20 ms is 10 × the control limit, but Read is a bulk read: within its own budget.
        probeCycle();
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode(), cfg.getServiceCalls());
        assertTrue(cfg.getServiceCalls().contains("0 of 0 timed calls took longer than 2 ms"), cfg.getServiceCalls());
        assertTrue(cfg.getServiceCalls().endsWith("0 of 6 bulk reads took longer than 400 ms to the first byte"),
                cfg.getServiceCalls());

        // A bulk regression: the same reads against a 5 ms bulk budget (limit 10 ms).
        cfg.setBulkLatencyBudgetMillis(5);
        for (int i = 0; i < 4; i++) {
            LogdConnection.get().blocking().read(req);
            offset.addAndGet(PROBE_INTERVAL);
        }
        probeCycle();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());
        assertTrue(cfg.getRollbackReason().contains("p99 time to first byte of bulk reads is above 10 ms "
                + "(2 × the 5 ms bulk budget)"), cfg.getRollbackReason());
    }

    @Test
    void incompatibleServiceRollsBackOnVersionMismatch() throws Exception {
        enable(Mode.VERIFY);
        fake.apiPackages = List.of("jr.common.v1");
        probeCycle();
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        assertFalse(LogdConnection.get().isUp());
        assertEquals(Mode.SHADOW, cfg.getEffectiveMode());
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from VERIFY to SHADOW: version mismatch between "
                + "adapter and service: jr-logd is not compatible with this adapter"), cfg.getRollbackReason());
        assertTrue(monitor().isActivated());
    }
}
