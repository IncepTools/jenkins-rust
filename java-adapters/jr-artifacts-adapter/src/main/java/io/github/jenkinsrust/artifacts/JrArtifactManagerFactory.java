package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.model.Run;
import jenkins.model.ArtifactManager;
import jenkins.model.ArtifactManagerFactory;
import jenkins.model.ArtifactManagerFactoryDescriptor;
import org.jenkinsci.Symbol;
import org.kohsuke.stapler.DataBoundConstructor;

/**
 * The JEP-202 entry point: listed under <b>Artifact Management for Builds</b>
 * ({@code jenkins.model.ArtifactManagerConfiguration}), it gives builds a
 * {@link JrArtifactManager}.
 *
 * <p>Core asks it in {@code Run.pickArtifactManager()}, the first time a build archives, while
 * holding the build's lock. It therefore decides from cached state only and does no I/O. It
 * returns {@code null}, so the stock manager is used and nothing is recorded in the build, when:
 *
 * <ul>
 *   <li>the adapter is disabled or has no address ({@link JrArtifactsConfiguration#isActive()});</li>
 *   <li>the last health probe did not find jr-artifacts up and compatible.</li>
 * </ul>
 *
 * <p>The class has no settings: connection and stage are global ({@link JrArtifactsConfiguration}),
 * so rolling back is one setting. Its class name is saved in
 * {@code jenkins.model.ArtifactManagerConfiguration.xml}: never rename it. A factory listed before
 * this one (for example another plugin's) wins, as core asks the factories in order.
 */
public class JrArtifactManagerFactory extends ArtifactManagerFactory {

    /** Creates the factory. It has no settings. */
    @DataBoundConstructor
    public JrArtifactManagerFactory() {}

    @CheckForNull
    @Override
    public ArtifactManager managerFor(Run<?, ?> build) {
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        if (!cfg.isActive()) {
            return null;
        }
        if (!ArtifactsConnection.get().isUpForDecision()) {
            ArtifactsStats.get().stockFallbacks.incrementAndGet();
            return null;
        }
        ArtifactsStats.get().managed.incrementAndGet();
        return new JrArtifactManager(build);
    }

    /** The descriptor; {@code jrArtifacts} in JCasC's {@code artifactManagerFactories} list. */
    @Extension
    @Symbol("jrArtifacts")
    public static final class DescriptorImpl extends ArtifactManagerFactoryDescriptor {
        @NonNull
        @Override
        public String getDisplayName() {
            return "jr-artifacts (Jenkins Rust artifact storage)";
        }
    }
}
