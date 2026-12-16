package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.model.Run;
import io.jenkins.plugins.opentelemetry.JenkinsControllerOpenTelemetry;
import io.jenkins.plugins.opentelemetry.job.OtelTraceService;
import io.jenkins.plugins.opentelemetry.job.log.OtelLogStorageFactory;
import io.opentelemetry.api.trace.SpanContext;
import org.jenkinsci.plugins.workflow.log.LogStorageFactory;

/**
 * Integration with the Jenkins OpenTelemetry plugin, loaded only when that plugin is installed
 * ({@code optional = true}: without the plugin this class fails to link and Jenkins skips it).
 *
 * <ul>
 *   <li>Trace propagation: the build's root span ({@code OtelTraceService.getPipelineRootSpan})
 *       becomes the parent of jr-logd's spans.
 *   <li>Coexistence: the plugin always registers its own {@code LogStorageFactory}, which
 *       returns null while its log export is off. That factory is then inert, and the adapter
 *       stays active. With the plugin's log export on, the adapter stands aside, as for any
 *       other log storage plugin.
 * </ul>
 */
@Extension(optional = true)
public class OpenTelemetryIntegration implements TraceparentSource, InertLogStorageFactory {

    @CheckForNull
    @Override
    public String traceparent(@NonNull Run<?, ?> run) {
        SpanContext c = OtelTraceService.get().getPipelineRootSpan(run).getSpanContext();
        if (!c.isValid()) {
            return null;
        }
        return "00-" + c.getTraceId() + "-" + c.getSpanId() + "-" + c.getTraceFlags().asHex();
    }

    @Override
    public boolean isInert(@NonNull LogStorageFactory other) {
        return other instanceof OtelLogStorageFactory && !JenkinsControllerOpenTelemetry.get().isLogsEnabled();
    }
}
