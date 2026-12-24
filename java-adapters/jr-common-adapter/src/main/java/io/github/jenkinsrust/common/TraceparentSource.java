package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionPoint;
import hudson.model.Run;

/**
 * Supplies the W3C {@code traceparent} of a build, so a service's spans join the build's trace.
 *
 * <p>This plugin ships one implementation for the Jenkins OpenTelemetry plugin
 * ({@link OpenTelemetryTraceparentSource}), which returns null unless that plugin is installed
 * and active. Other tracing plugins can add their own. Every adapter asks all sources through
 * {@link Traceparent#forRun}.
 */
public interface TraceparentSource extends ExtensionPoint {

    /**
     * Called from the adapter's worker threads, never while a Jenkins lock is held by the adapter.
     * Must be cheap and must not do network I/O.
     *
     * @param run the build the call is for
     * @return a version-00 traceparent such as {@code 00-<32 hex>-<16 hex>-01}, or null if the
     *     build has no trace
     */
    @CheckForNull
    String traceparent(@NonNull Run<?, ?> run);
}
