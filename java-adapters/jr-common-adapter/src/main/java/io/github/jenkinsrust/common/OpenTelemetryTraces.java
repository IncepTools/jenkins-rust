package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Run;
import io.jenkins.plugins.opentelemetry.job.OtelTraceService;
import io.opentelemetry.api.trace.SpanContext;

/**
 * The only class of this plugin that names OpenTelemetry plugin types. Call it only after
 * {@link OptionalPlugin#isActive} returned true for that plugin.
 */
final class OpenTelemetryTraces {

    private OpenTelemetryTraces() {}

    @CheckForNull
    static String traceparent(@NonNull Run<?, ?> run) {
        SpanContext c = OtelTraceService.get().getPipelineRootSpan(run).getSpanContext();
        if (!c.isValid()) {
            return null;
        }
        return "00-" + c.getTraceId() + "-" + c.getSpanId() + "-" + c.getTraceFlags().asHex();
    }
}
