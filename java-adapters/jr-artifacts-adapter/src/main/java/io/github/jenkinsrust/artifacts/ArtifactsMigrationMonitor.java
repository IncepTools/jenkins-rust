package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import hudson.Extension;
import io.github.jenkinsrust.common.AbstractMigrationMonitor;

/**
 * Warns administrators (in <b>Manage Jenkins</b>) when the jr-artifacts copy mismatch or
 * incomplete rate is over its threshold, or when the adapter rolled itself back one stage. The
 * <b>Reset after review</b> action is inherited from {@link AbstractMigrationMonitor}
 * (jr-common-adapter). This class name is the monitor's saved ID: never rename it.
 */
@Extension
public class ArtifactsMigrationMonitor extends AbstractMigrationMonitor {

    @Override
    public String getDisplayName() {
        return "jr-artifacts migration health";
    }

    @Override
    protected boolean isAdapterActive() {
        return JrArtifactsConfiguration.get().isActive();
    }

    @Override
    protected boolean isRolledBack() {
        return JrArtifactsConfiguration.get().getRolledBackTo() != null;
    }

    @Override
    @CheckForNull
    protected String thresholdProblem() {
        return ArtifactsMigrationGuard.get().getThresholdProblem();
    }

    /** @return the configuration, for the view */
    public JrArtifactsConfiguration getConfiguration() {
        return JrArtifactsConfiguration.get();
    }

    /** @return the guard, for the view */
    public ArtifactsMigrationGuard getGuard() {
        return ArtifactsMigrationGuard.get();
    }

    @Override
    protected void reset() {
        ArtifactsMigrationGuard.get().reset();
        JrArtifactsConfiguration.get().clearRollback();
    }
}
