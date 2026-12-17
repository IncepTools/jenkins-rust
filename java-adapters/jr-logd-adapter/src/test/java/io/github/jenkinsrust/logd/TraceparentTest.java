package io.github.jenkinsrust.logd;

import io.github.jenkinsrust.common.Traceparent;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import io.jenkins.plugins.opentelemetry.JenkinsOpenTelemetryPluginConfiguration;
import io.jenkins.plugins.opentelemetry.job.MonitoringAction;
import java.util.List;
import java.util.stream.Collectors;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/** W3C traceparent propagation to jr-logd (roadmap N1, adapter side). */
@WithJenkins
class TraceparentTest {

    private static final String TP = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    private JenkinsRule j;
    private FakeLogService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeLogService();
        fake.start();
        TestTuning.fast();
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.SHADOW);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
        LogdConnection.get().close();
        TestTuning.restore();
    }

    @Test
    void headerSentOnlyWithAValidValue() {
        fake.traceHeaders.clear(); // drop the health probe of setUp
        StatRequest req = StatRequest.newBuilder().setBuild(BuildRef.newBuilder().setJob("j").setNumber(1)).build();
        LogdConnection.get().blocking(TP).stat(req);
        LogdConnection.get().blocking(null).stat(req);
        LogdConnection.get().blocking("00-not-a-trace").stat(req);
        LogdConnection.get().blocking("00-00000000000000000000000000000000-b7ad6b7169203331-01").stat(req);
        assertEquals(List.of("Stat " + TP, "Stat -", "Stat -", "Stat -"), fake.traceHeaders);
    }

    @Test
    void validation() {
        assertTrue(Traceparent.isValid(TP));
        assertFalse(Traceparent.isValid(null));
        assertFalse(Traceparent.isValid(TP.toUpperCase(java.util.Locale.ROOT)));
        assertFalse(Traceparent.isValid("01-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"));
        assertFalse(Traceparent.isValid("00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01"));
        assertFalse(Traceparent.isValid(TP + "\r\nx: y"));
    }

    /**
     * With the OpenTelemetry plugin installed and given an OTLP endpoint (an unused loopback port:
     * export fails quietly, spans are still real), every call for a build carries the build's root
     * span as parent. The plugin's own log storage factory stays inert, so the adapter is active.
     */
    @Test
    void openTelemetryPluginRootSpanIsPropagated() throws Exception {
        JenkinsOpenTelemetryPluginConfiguration otel = JenkinsOpenTelemetryPluginConfiguration.get();
        otel.setEndpoint("http://127.0.0.1:9");
        otel.configureOpenTelemetrySdk();

        long matched = ShadowStats.get().getMatched();
        WorkflowJob p = j.createProject(WorkflowJob.class);
        p.setDefinition(new CpsFlowDefinition("echo 'traced'", true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        long end = System.currentTimeMillis() + 60_000;
        while (ShadowStats.get().getMatched() == matched && System.currentTimeMillis() < end) {
            Thread.sleep(50);
        }
        assertTrue(ShadowStats.get().getMatched() > matched, "adapter stayed active: " + ShadowStats.get());

        // The root span has ended with the build; its action keeps the ids.
        MonitoringAction root = b.getAction(MonitoringAction.class);
        assertTrue(root != null && root.getTraceId() != null, "the OpenTelemetry plugin traced the build");
        String expected = "00-" + root.getTraceId() + "-" + root.getSpanId() + "-";
        List<String> calls = fake.traceHeaders.stream()
                .filter(h -> !h.startsWith("Check ") && !h.startsWith("GetInfo "))
                .collect(Collectors.toList());
        assertFalse(calls.isEmpty());
        for (String h : calls) {
            assertTrue(h.contains(" " + expected), h + " vs " + expected + " in " + calls);
        }
    }
}
