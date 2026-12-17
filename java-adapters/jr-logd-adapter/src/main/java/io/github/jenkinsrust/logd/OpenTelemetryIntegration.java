package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import io.jenkins.plugins.opentelemetry.JenkinsControllerOpenTelemetry;
import io.jenkins.plugins.opentelemetry.job.log.OtelLogStorageFactory;
import org.jenkinsci.plugins.workflow.log.LogStorageFactory;

/**
 * Coexistence with the Jenkins OpenTelemetry plugin, loaded only when that plugin is installed
 * ({@code optional = true}: without the plugin this class fails to link and Jenkins skips it).
 * The plugin always registers its own {@code LogStorageFactory}, which returns null while its log
 * export is off. That factory is then inert, and the adapter stays active. With the plugin's log
 * export on, the adapter stands aside, as for any other log storage plugin.
 *
 * <p>Trace propagation with the same plugin is shared by all adapters:
 * {@code io.github.jenkinsrust.common.OpenTelemetryTraceparentSource} in jr-common-adapter.
 */
@Extension(optional = true)
public class OpenTelemetryIntegration implements InertLogStorageFactory {

    @Override
    public boolean isInert(@NonNull LogStorageFactory other) {
        return other instanceof OtelLogStorageFactory && !JenkinsControllerOpenTelemetry.get().isLogsEnabled();
    }
}
