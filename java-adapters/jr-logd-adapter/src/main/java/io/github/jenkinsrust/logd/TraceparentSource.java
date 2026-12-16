package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionPoint;
import hudson.model.Run;

/**
 * Supplies the W3C {@code traceparent} of a build, so jr-logd's spans join the build's trace.
 *
 * <p>The adapter ships one implementation for the Jenkins OpenTelemetry plugin
 * ({@link OpenTelemetryIntegration}), active only when that plugin is installed. Other tracing
 * plugins can add their own.
 */
public interface TraceparentSource extends ExtensionPoint {

    /**
     * Called from the adapter's worker threads, never while a Jenkins lock is held by the adapter.
     * Must be cheap and must not do network I/O.
     *
     * @param run the build whose log is being copied
     * @return a version-00 traceparent such as {@code 00-<32 hex>-<16 hex>-01}, or null if the
     *     build has no trace
     */
    @CheckForNull
    String traceparent(@NonNull Run<?, ?> run);
}
