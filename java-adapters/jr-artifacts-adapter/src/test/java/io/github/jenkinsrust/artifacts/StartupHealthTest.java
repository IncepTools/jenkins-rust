package io.github.jenkinsrust.artifacts;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.Launcher;
import hudson.model.AbstractBuild;
import hudson.model.BuildListener;
import hudson.model.FreeStyleBuild;
import hudson.model.FreeStyleProject;
import hudson.tasks.ArtifactArchiver;
import java.io.IOException;
import jenkins.model.ArtifactManagerConfiguration;
import jenkins.model.StandardArtifactManager;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.RegisterExtension;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.TestBuilder;
import org.jvnet.hudson.test.junit.jupiter.JenkinsSessionExtension;

/**
 * The health of jr-artifacts right after Jenkins starts. The artifact manager of a build is chosen
 * once; a build that started before the first periodic probe (at a random delay of up to 30
 * seconds) used to get the stock manager for its whole life, as if jr-artifacts were down.
 */
class StartupHealthTest {

    @RegisterExtension
    private final JenkinsSessionExtension sessions = new JenkinsSessionExtension();

    private FakeArtifactService fake;

    @BeforeEach
    void setUp() throws Exception {
        fake = new FakeArtifactService();
        fake.start();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
    }

    private void configure(JenkinsRule j) throws IOException {
        ArtifactManagerConfiguration.get().getArtifactManagerFactories().add(new JrArtifactManagerFactory());
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.SHADOW);
        cfg.setEnabled(true); // saved to disk; no probe, as when Jenkins restarts with it on
    }

    private static FreeStyleProject job(JenkinsRule j) throws IOException {
        FreeStyleProject p = j.createFreeStyleProject("p");
        p.getBuildersList().add(new TestBuilder() {
            @Override
            public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                    throws InterruptedException, IOException {
                build.getWorkspace().child("a.txt").write("after restart", "UTF-8");
                return true;
            }
        });
        p.getPublishersList().add(new ArtifactArchiver("a.txt"));
        return p;
    }

    @Test
    void firstBuildAfterRestartUsesJrArtifacts() throws Throwable {
        sessions.then(this::configure);
        sessions.then(j -> {
            assertNotNull(ArtifactManagerConfiguration.get().getArtifactManagerFactories().get(JrArtifactManagerFactory.class));
            // Probed while Jenkins started, before any build could: not UNKNOWN.
            assertTrue(ArtifactsConnection.get().isUp(), ArtifactsConnection.get().describeHealth());
            long fallbacks = ArtifactsStats.get().getStockFallbacks();
            FreeStyleBuild b = j.buildAndAssertSuccess(job(j));
            assertInstanceOf(JrArtifactManager.class, b.getArtifactManager());
            assertEquals(fallbacks, ArtifactsStats.get().getStockFallbacks(), ArtifactsStats.get().toString());
            long end = System.currentTimeMillis() + 60_000;
            while (!ShadowCopier.get().isIdle() && System.currentTimeMillis() < end) {
                Thread.sleep(50);
            }
            assertTrue(ShadowCopier.get().isIdle(), "copy finished: " + ArtifactsStats.get());
        });
    }

    @Test
    void firstBuildAfterRestartWhileDownUsesStock() throws Throwable {
        sessions.then(this::configure);
        fake.down = true;
        sessions.then(j -> {
            assertFalse(ArtifactsConnection.get().isUp());
            assertTrue(ArtifactsConnection.get().describeHealth().startsWith("DOWN"), ArtifactsConnection.get().describeHealth());
            FreeStyleBuild b = j.buildAndAssertSuccess(job(j));
            assertInstanceOf(StandardArtifactManager.class, b.getArtifactManager());
            try (java.io.InputStream in = b.getArtifactManager().root().child("a.txt").open()) {
                assertEquals("after restart", new String(in.readAllBytes(), java.nio.charset.StandardCharsets.UTF_8));
            }
        });
    }
}
