package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionList;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorageFactory;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.RegisterExtension;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.RealJenkinsExtension;

/**
 * The OpenTelemetry plugin is an optional dependency. Without it, and with another
 * {@link LogStorageFactory} installed, Pipeline builds must still run: the adapter stands aside.
 * Plugin compatibility testing found every build failing there with {@code NoClassDefFoundError:
 * OtelLogStorageFactory}, because judging the other factory touched a class of the missing plugin.
 *
 * <p>Uses {@link RealJenkinsExtension} with the plugin omitted: the flat test classpath of
 * {@code JenkinsRule} always holds the optional plugin's classes, which hides the failure. Only a
 * real plugin class loader leaves them out, as on a controller without the plugin. The other
 * factory is registered from the step, because {@code @TestExtension} needs {@code JenkinsRule}'s
 * test environment and an {@code @Extension} in test sources would reach every other test here.
 */
class WithoutOpenTelemetryTest {

    @RegisterExtension
    private final RealJenkinsExtension extension = new RealJenkinsExtension().omitPlugins("opentelemetry");

    @Test
    void pipelineBuildsRunNextToAnotherLogStorageFactory() throws Throwable {
        extension.then(WithoutOpenTelemetryTest::buildInShadowAndPrimary);
    }

    private static void buildInShadowAndPrimary(JenkinsRule r) throws Throwable {
        assertNull(r.jenkins.getPluginManager().getPlugin("opentelemetry"), "the test needs the OpenTelemetry plugin absent");
        ClassLoader adapter = r.jenkins.getPluginManager().getPlugin("jr-logd-adapter").classLoader;
        assertThrows(ClassNotFoundException.class,
                () -> Class.forName("io.jenkins.plugins.opentelemetry.job.log.OtelLogStorageFactory", false, adapter),
                "the adapter's class loader must not see the OpenTelemetry plugin's classes");

        ExtensionList.lookup(LogStorageFactory.class).add(new OtherLogStorageFactory());

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        // Never contacted: the adapter stands aside before it asks the service anything.
        cfg.setAddress("localhost:jr-logd-not-contacted");
        cfg.setEnabled(true);
        WorkflowJob p = r.createProject(WorkflowJob.class, "p");
        p.setDefinition(new CpsFlowDefinition("echo 'hello'", true));
        for (Mode mode : new Mode[] {Mode.SHADOW, Mode.PRIMARY}) {
            cfg.setMode(mode);
            WorkflowRun b = r.buildAndAssertSuccess(p);
            r.assertLogContains("hello", b);
            assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()), mode + ": stock storage");
        }
    }

    /** Another log storage plugin that leaves every build to stock storage. */
    static final class OtherLogStorageFactory implements LogStorageFactory {
        @CheckForNull
        @Override
        public LogStorage forBuild(@NonNull FlowExecutionOwner owner) {
            return null;
        }
    }
}
