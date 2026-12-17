package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.model.Run;
import io.jenkins.plugins.opentelemetry.job.OtelTraceService;
import io.opentelemetry.api.trace.SpanContext;

/**
 * Trace propagation with the Jenkins OpenTelemetry plugin, loaded only when that plugin is
 * installed ({@code optional = true}: without the plugin this class fails to link and Jenkins
 * skips it). The build's root span ({@code OtelTraceService.getPipelineRootSpan}) becomes the
 * parent of the service's spans.
 */
@Extension(optional = true)
public class OpenTelemetryTraceparentSource implements TraceparentSource {

    @CheckForNull
    @Override
    public String traceparent(@NonNull Run<?, ?> run) {
        SpanContext c = OtelTraceService.get().getPipelineRootSpan(run).getSpanContext();
        if (!c.isValid()) {
            return null;
        }
        return "00-" + c.getTraceId() + "-" + c.getSpanId() + "-" + c.getTraceFlags().asHex();
    }
}
