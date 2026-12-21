package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.nio.file.Files;
import java.util.function.BooleanSupplier;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.RegisterExtension;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.JenkinsSessionExtension;

/**
 * The health of jr-logd right after Jenkins starts. The first periodic probe runs at a random
 * delay of up to 30 seconds; a build that started before it used to be treated as if jr-logd were
 * down, and was never copied. Found in the S benchmark on Jenkins 2.595: 5 of 400 builds.
 */
class StartupHealthTest {

    @RegisterExtension
    private final JenkinsSessionExtension sessions = new JenkinsSessionExtension();

    private FakeLogService fake;

    @BeforeEach
    void setUp() throws Exception {
        fake = new FakeLogService();
        fake.start();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
    }

    private void configure(JenkinsRule j) throws Exception {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.SHADOW);
        cfg.setEnabled(true); // saved to disk; no probe, as when Jenkins restarts with it on
        WorkflowJob p = j.createProject(WorkflowJob.class, "p");
        p.setDefinition(new CpsFlowDefinition("echo 'first build after start'", true));
    }

    private static void await(String what, long millis, BooleanSupplier cond) throws InterruptedException {
        long end = System.currentTimeMillis() + millis;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; stats: " + ShadowStats.get());
            }
            Thread.sleep(50);
        }
    }

    @Test
    void firstBuildAfterRestartIsShadowed() throws Throwable {
        sessions.then(this::configure);
        sessions.then(j -> {
            // Probed while Jenkins started, before any build could: not UNKNOWN.
            assertTrue(LogdConnection.get().isUp(), LogdConnection.get().describeHealth());
            TestTuning.fast();
            try {
                long fallbacks = ShadowStats.get().getStockFallbacks();
                long matched = ShadowStats.get().getMatched();
                WorkflowRun b = j.buildAndAssertSuccess(j.jenkins.getItemByFullName("p", WorkflowJob.class));
                await("shadow verification", 30_000, () -> ShadowStats.get().getMatched() > matched);
                byte[] copy = fake.bytesOf("p", b.getNumber());
                assertNotNull(copy, "the first build after the restart was copied to jr-logd");
                assertArrayEquals(Files.readAllBytes(new File(b.getRootDir(), "log").toPath()), copy);
                assertEquals(fallbacks, ShadowStats.get().getStockFallbacks(), ShadowStats.get().toString());
            } finally {
                TestTuning.restore();
            }
        });
    }

    @Test
    void firstBuildAfterRestartWhileDownUsesStock() throws Throwable {
        sessions.then(this::configure);
        fake.down = true;
        sessions.then(j -> {
            assertFalse(LogdConnection.get().isUp());
            assertTrue(LogdConnection.get().describeHealth().startsWith("DOWN"), LogdConnection.get().describeHealth());
            long fallbacks = ShadowStats.get().getStockFallbacks();
            WorkflowRun b = j.buildAndAssertSuccess(j.jenkins.getItemByFullName("p", WorkflowJob.class));
            j.assertLogContains("first build after start", b);
            assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
            assertTrue(fake.logs.isEmpty(), "nothing sent while down");
            assertTrue(ShadowStats.get().getStockFallbacks() > fallbacks);
        });
    }

    @Test
    void decisionOnUnknownHealthStartsAProbe() throws Throwable {
        sessions.then(j -> {
            // The address set without the configuration page (a JCasC reload, for example): not probed.
            JrLogdConfiguration cfg = JrLogdConfiguration.get();
            cfg.setAddress(fake.name);
            cfg.setEnabled(true);
            assertFalse(LogdConnection.get().isHealthKnown(), LogdConnection.get().describeHealth());
            assertFalse(LogdConnection.get().isUpForDecision(), "no answer yet: stock for this decision");
            // Well before the periodic probe (every 30 seconds, first one at a random delay): one
            // second leaves it a small chance to land in the window and hide a missing probe.
            await("the probe started by the decision", 1_000, () -> LogdConnection.get().isUp());
            assertTrue(LogdConnection.get().isUpForDecision());
        });
    }
}
