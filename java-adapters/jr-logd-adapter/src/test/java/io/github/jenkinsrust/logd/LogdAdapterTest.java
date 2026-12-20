package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.model.Label;
import java.io.ByteArrayOutputStream;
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
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

@WithJenkins
class LogdAdapterTest {

    /** Output from the controller, an agent (remoting), parallel branches and odd bytes. */
    private static final String PIPELINE = """
            echo 'hello from the controller'
            node('remote') {
              sh 'printf "line one\\\\nno newline at end"'
              sh 'printf "\\\\033[31mred\\\\033[0m and unicode \\\\303\\\\251\\\\n"'
            }
            parallel a: { echo 'branch a' }, b: { echo 'branch b' }
            echo 'bye'
            """;

    private JenkinsRule j;
    private FakeLogService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeLogService();
        fake.start();
        TestTuning.fast();
        j.createOnlineSlave(Label.get("remote"));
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
    }

    private WorkflowJob job() throws Exception {
        WorkflowJob p = j.createProject(WorkflowJob.class, "p");
        p.setDefinition(new CpsFlowDefinition(PIPELINE, true));
        return p;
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

    private static String plain(hudson.console.AnnotatedLargeText<?> t) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        t.writeLogTo(0, out);
        return out.toString(java.nio.charset.StandardCharsets.UTF_8);
    }

    private static String html(hudson.console.AnnotatedLargeText<?> t) throws Exception {
        java.io.StringWriter w = new java.io.StringWriter();
        t.writeHtmlTo(0, w);
        return w.toString();
    }

    @Test
    void disabledUsesStockStorage() throws Exception {
        assertFalse(JrLogdConfiguration.get().isEnabled(), "off by default");
        WorkflowRun b = j.buildAndAssertSuccess(job());
        assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
        assertNull(new LogdLogStorageFactory().forBuild(b.asFlowExecutionOwner()));
        j.assertLogContains("hello from the controller", b);
        assertTrue(fake.logs.isEmpty(), "nothing sent while disabled");
        assertEquals(0, fake.appends.get());
    }

    @Test
    void shadowCopiesExactBytesAndConsoleMatchesStock() throws Exception {
        WorkflowJob p = job();
        WorkflowRun stock = j.buildAndAssertSuccess(p);

        enable(Mode.SHADOW);
        long matched = ShadowStats.get().getMatched();
        long mismatchedBefore = ShadowStats.get().getMismatched();
        WorkflowRun shadowed = j.buildAndAssertSuccess(p);
        await("shadow verification", () -> ShadowStats.get().getMatched() > matched);

        // What users see is the stock log, identical to the run without the adapter.
        assertEquals(JenkinsRule.getLog(stock), JenkinsRule.getLog(shadowed));
        assertArrayEquals(stockBytes(shadowed), rawLog(shadowed));
        // jr-logd received exactly the same bytes.
        byte[] copy = fake.bytesOf("p", shadowed.getNumber());
        assertNotNull(copy);
        assertArrayEquals(stockBytes(shadowed), copy);
        assertTrue(fake.logs.get("p#" + shadowed.getNumber()).closed, "Close called at build end");
        assertEquals(mismatchedBefore, ShadowStats.get().getMismatched());
        // Shadow mode never writes the PRIMARY marker.
        assertFalse(new File(shadowed.getRootDir(), VerifiedMarker.FILE_NAME).exists());
    }

    @Test
    void serviceDownAtStartUsesStock() throws Exception {
        enable(Mode.SHADOW);
        fake.down = true;
        LogdConnection.get().probe();
        assertFalse(LogdConnection.get().isUp());
        long fallbacks = ShadowStats.get().getStockFallbacks();

        WorkflowRun b = j.buildAndAssertSuccess(job());
        j.assertLogContains("bye", b);
        assertArrayEquals(stockBytes(b), rawLog(b));
        assertTrue(fake.logs.isEmpty());
        assertTrue(ShadowStats.get().getStockFallbacks() > fallbacks);
    }

    @Test
    void notServingOrIncompatibleServiceUsesStock() throws Exception {
        enable(Mode.SHADOW);
        assertTrue(LogdConnection.get().isUp());

        fake.healthStatus = io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse.ServingStatus.NOT_SERVING;
        LogdConnection.get().probe();
        assertFalse(LogdConnection.get().isUp());
        assertTrue(LogdConnection.get().describeHealth().startsWith("DOWN"), LogdConnection.get().describeHealth());

        fake.healthStatus = io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse.ServingStatus.SERVING;
        fake.apiPackages = java.util.List.of("jr.common.v1", "jr.logd.v2");
        LogdConnection.get().probe();
        assertFalse(LogdConnection.get().isUp());
        String health = LogdConnection.get().describeHealth();
        assertTrue(health.startsWith("INCOMPATIBLE") && health.contains("jr.logd.v1"), health);
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        assertEquals(hudson.util.FormValidation.Kind.ERROR, cfg.doCheckEnabled(true).kind);
        hudson.util.FormValidation test = cfg.doTestConnection(fake.name, 5, false, "", "", false);
        assertEquals(hudson.util.FormValidation.Kind.ERROR, test.kind);
        assertTrue(test.getMessage().contains("upgraded"), test.getMessage());

        // Builds keep stock storage while the service is incompatible.
        WorkflowRun b = j.buildAndAssertSuccess(job());
        assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
        assertTrue(fake.logs.isEmpty());
    }

    @Test
    void serviceFailingMidBuildDoesNotAffectBuild() throws Exception {
        enable(Mode.SHADOW);
        fake.failAppend = true; // Open works, every Append fails
        long incomplete = ShadowStats.get().getIncomplete();

        WorkflowRun b = j.buildAndAssertSuccess(job());
        await("copy abandoned", () -> ShadowStats.get().getIncomplete() > incomplete);
        j.assertLogContains("bye", b);
        assertArrayEquals(stockBytes(b), rawLog(b));
    }

    @Test
    void primaryReadsVerifiedLogFromServiceAndFallsBack() throws Exception {
        enable(Mode.PRIMARY);
        long matched = ShadowStats.get().getMatched();
        WorkflowRun b = j.buildAndAssertSuccess(job());
        await("verification", () -> ShadowStats.get().getMatched() > matched);
        await("finalized", () -> !b.isLogUpdated());
        File marker = new File(b.getRootDir(), VerifiedMarker.FILE_NAME);
        assertTrue(marker.isFile(), "verified marker written");
        assertInstanceOf(PrimaryReadStorage.class, LogStorage.of(b.asFlowExecutionOwner()));

        byte[] expected = stockBytes(b);
        int reads = fake.reads.get();
        assertArrayEquals(expected, rawLog(b));
        assertTrue(fake.reads.get() > reads, "read from jr-logd");
        // Plain text and HTML rendering are identical to stock storage.
        var stockText = FileLogStorage.forFile(new File(b.getRootDir(), "log")).overallLog(b, true);
        assertEquals(plain(stockText), plain(b.getLogText()));
        assertEquals(html(stockText), html(b.getLogText()));

        // Service down: same bytes, from the stock file.
        fake.down = true;
        long readFallbacks = ShadowStats.get().getReadFallbacks();
        assertArrayEquals(expected, rawLog(b));
        assertTrue(ShadowStats.get().getReadFallbacks() > readFallbacks);
    }

    /**
     * Core deletes a job without calling {@code RunListener.onDeleted} for its builds, so jr-logd
     * keeps the closed log of {@code p#1}. Build 1 of a new job with the same name must still be
     * copied: the stale log is deleted before the first Append.
     */
    @Test
    void newJobWithTheNameOfADeletedJobIsCopied() throws Exception {
        enable(Mode.PRIMARY);
        long matched = ShadowStats.get().getMatched();
        WorkflowRun first = j.buildAndAssertSuccess(job());
        await("first verification", () -> ShadowStats.get().getMatched() > matched);
        assertTrue(fake.logs.get("p#1").closed);
        first.getParent().delete();
        assertNotNull(fake.logs.get("p#1"), "core does not tell the adapter about the builds of a deleted job");

        WorkflowJob again = j.createProject(WorkflowJob.class, "p");
        again.setDefinition(new CpsFlowDefinition("echo 'the second job p'", true));
        long matched2 = ShadowStats.get().getMatched();
        long incomplete = ShadowStats.get().getIncomplete();
        long stale = ShadowStats.get().getStaleDeleted();
        WorkflowRun b = j.buildAndAssertSuccess(again);
        assertEquals(1, b.getNumber());
        await("second verification", () -> ShadowStats.get().getMatched() > matched2);
        await("finalized", () -> !b.isLogUpdated());
        assertEquals(incomplete, ShadowStats.get().getIncomplete(), "copy not abandoned");
        assertEquals(stale + 1, ShadowStats.get().getStaleDeleted());
        assertArrayEquals(stockBytes(b), fake.bytesOf("p", 1));
        assertTrue(new File(b.getRootDir(), VerifiedMarker.FILE_NAME).isFile());
        assertInstanceOf(PrimaryReadStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
        j.assertLogContains("the second job p", b);
    }

    /** A log left open with bytes (for example the controller died mid-build) is stale too. */
    @Test
    void openStaleLogWithBytesIsReplaced() throws Exception {
        enable(Mode.SHADOW);
        FakeLogService.Log left = new FakeLogService.Log();
        left.bytes.writeBytes("bytes of an earlier job called p\n".getBytes(java.nio.charset.StandardCharsets.UTF_8));
        fake.logs.put("p#1", left);
        long matched = ShadowStats.get().getMatched();
        long incomplete = ShadowStats.get().getIncomplete();
        WorkflowRun b = j.buildAndAssertSuccess(job());
        await("verification", () -> ShadowStats.get().getMatched() > matched);
        assertEquals(incomplete, ShadowStats.get().getIncomplete());
        assertArrayEquals(stockBytes(b), fake.bytesOf("p", 1));
    }

    @Test
    void configurationRoundTripsThroughTheUi() throws Exception {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress("localhost:7411");
        cfg.setMode(Mode.PRIMARY);
        cfg.setDeadlineSeconds(9);
        cfg.setEnabled(true);
        j.configRoundtrip();
        cfg = JrLogdConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:7411", cfg.getAddress());
        assertEquals(Mode.PRIMARY, cfg.getMode());
        assertEquals(9, cfg.getDeadlineSeconds());
    }
}
