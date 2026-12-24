package io.github.jenkinsrust.common;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import hudson.ExtensionList;
import hudson.model.FreeStyleBuild;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.RegisterExtension;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.RealJenkinsExtension;

/**
 * Without the optional OpenTelemetry plugin, no trace source may touch that plugin's classes.
 * {@code OpenTelemetryTraceparentSource} was {@code @Extension(optional = true)}, which still
 * registered it, and each call then failed with {@code NoClassDefFoundError}. Only a real plugin
 * class loader leaves the optional plugin's classes out, so this uses
 * {@link RealJenkinsExtension}; the flat test classpath of {@code JenkinsRule} always holds them.
 */
class WithoutOpenTelemetryTest {

    @RegisterExtension
    private final RealJenkinsExtension extension = new RealJenkinsExtension().omitPlugins("opentelemetry");

    @Test
    void traceSourcesReturnNothingWithoutThePlugin() throws Throwable {
        extension.then(WithoutOpenTelemetryTest::askEverySource);
    }

    private static void askEverySource(JenkinsRule r) throws Throwable {
        assertNull(r.jenkins.getPluginManager().getPlugin("opentelemetry"), "the test needs the OpenTelemetry plugin absent");
        ClassLoader adapter = r.jenkins.getPluginManager().getPlugin("jr-common-adapter").classLoader;
        assertThrows(ClassNotFoundException.class,
                () -> Class.forName("io.jenkins.plugins.opentelemetry.job.OtelTraceService", false, adapter),
                "the adapter's class loader must not see the OpenTelemetry plugin's classes");
        assertFalse(OptionalPlugin.isActive("opentelemetry"));

        FreeStyleBuild b = r.buildAndAssertSuccess(r.createFreeStyleProject());
        for (TraceparentSource src : ExtensionList.lookup(TraceparentSource.class)) {
            assertNull(src.traceparent(b), src.getClass().getName());
        }
        assertNull(Traceparent.forRun(b).get());
    }
}
