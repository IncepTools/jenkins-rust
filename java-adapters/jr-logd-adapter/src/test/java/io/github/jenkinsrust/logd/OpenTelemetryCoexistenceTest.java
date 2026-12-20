package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertNotNull;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.RegisterExtension;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.RealJenkinsExtension;

/**
 * The adapters must work next to the OpenTelemetry plugin (ADR-0006). Its opentelemetry-api
 * dependency bundles an older protobuf-java, which core's dependency lookup used to find before
 * ours: the generated classes then failed with ProtobufRuntimeVersionException. Only real plugin
 * class loaders show this; this one checks a dependent adapter, so this uses {@link RealJenkinsExtension}, not the flat test classpath.
 */
class OpenTelemetryCoexistenceTest {

    @RegisterExtension
    private final RealJenkinsExtension extension = new RealJenkinsExtension();

    @Test
    void generatedProtobufLoadsWithTheOpenTelemetryPluginInstalled() throws Throwable {
        extension.then(OpenTelemetryCoexistenceTest::loadThroughPluginClassLoader);
    }

    private static void loadThroughPluginClassLoader(JenkinsRule r) throws Throwable {
        assertNotNull(r.jenkins.getPlugin("opentelemetry"), "the test needs the OpenTelemetry plugin loaded");
        ClassLoader plugin = r.jenkins.getPluginManager().getPlugin("jr-logd-adapter").classLoader;
        // Initialising a generated message runs protobuf's runtime version check.
        Class<?> c = Class.forName("io.github.jenkinsrust.proto.logd.v1.OpenRequest", true, plugin);
        assertNotNull(c.getMethod("getDefaultInstance").invoke(null));
    }
}
