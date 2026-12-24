package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.model.Run;

/**
 * Trace propagation with the Jenkins OpenTelemetry plugin: the build's root span
 * ({@code OtelTraceService.getPipelineRootSpan}) becomes the parent of the service's spans.
 *
 * <p>Always registered, and returns null unless the OpenTelemetry plugin is installed and active.
 * It names no class of that plugin: {@link OpenTelemetryTraces} does, and is loaded only after
 * {@link OptionalPlugin#isActive} (see there for why {@code @Extension(optional = true)} is not
 * enough).
 */
@Extension
public class OpenTelemetryTraceparentSource implements TraceparentSource {

    /** Short name of the OpenTelemetry plugin. */
    static final String PLUGIN = "opentelemetry";

    @CheckForNull
    @Override
    public String traceparent(@NonNull Run<?, ?> run) {
        if (!OptionalPlugin.isActive(PLUGIN)) {
            return null;
        }
        return OpenTelemetryTraces.traceparent(run);
    }
}
