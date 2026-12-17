package io.github.jenkinsrust.artifacts;

import hudson.Extension;
import hudson.model.Run;
import hudson.model.listeners.RunListener;

/**
 * When a build is finalized (no more {@code archive()} calls can come), queues the comparison of
 * its copy with the stock archive. Does no I/O on the calling thread beyond reading a small state
 * file for builds restored after a restart.
 */
@Extension
public class ArtifactsRunListener extends RunListener<Run<?, ?>> {

    @Override
    public void onFinalized(Run<?, ?> run) {
        if (run.getArtifactManager() instanceof JrArtifactManager) {
            ShadowCopier.get().finalizeAsync(run);
        }
    }
}
