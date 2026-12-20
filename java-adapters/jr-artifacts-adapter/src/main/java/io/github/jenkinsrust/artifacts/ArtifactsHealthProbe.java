package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealthProbe;

/**
 * Probes jr-artifacts every 30 seconds while the adapter is on, so choosing a build's artifact
 * manager never waits on the network.
 */
@Extension
public class ArtifactsHealthProbe extends ServiceHealthProbe {

    /** Creates the periodic work. */
    public ArtifactsHealthProbe() {
        super("jr-artifacts health probe");
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return ArtifactsConnection.get();
    }

    @Override
    protected void checkRollbackTriggers() {
        ArtifactsMigrationGuard.get().checkServiceTriggers();
    }
}
