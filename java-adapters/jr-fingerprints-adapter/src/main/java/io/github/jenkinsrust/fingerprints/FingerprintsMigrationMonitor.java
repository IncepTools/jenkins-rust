package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import hudson.Extension;
import io.github.jenkinsrust.common.AbstractMigrationMonitor;

/**
 * Warns administrators (in <b>Manage Jenkins</b>) when the jr-fingerprints copy mismatch or
 * failure rate is over its threshold, when the adapter rolled itself back one stage, or when
 * {@link JrFingerprintStorage} is selected but can't work as configured. The <b>Reset after
 * review</b> action is inherited from {@link AbstractMigrationMonitor} (jr-common-adapter). This
 * class name is the monitor's saved ID: never rename it.
 */
@Extension
public class FingerprintsMigrationMonitor extends AbstractMigrationMonitor {

    @Override
    public String getDisplayName() {
        return "jr-fingerprints migration health";
    }

    @Override
    public boolean isActivated() {
        return super.isActivated() || getStorageProblem() != null;
    }

    @Override
    protected boolean isAdapterActive() {
        return JrFingerprintsConfiguration.get().isActive();
    }

    @Override
    protected boolean isRolledBack() {
        return JrFingerprintsConfiguration.get().getRolledBackTo() != null;
    }

    @Override
    @CheckForNull
    protected String thresholdProblem() {
        return MigrationGuard.get().getThresholdProblem();
    }

    /** @return a problem with the selected {@link JrFingerprintStorage}, or null; for the view */
    @CheckForNull
    public String getStorageProblem() {
        return JrFingerprintStorage.problem();
    }

    /** @return the configuration, for the view */
    public JrFingerprintsConfiguration getConfiguration() {
        return JrFingerprintsConfiguration.get();
    }

    /** @return the guard, for the view */
    public MigrationGuard getGuard() {
        return MigrationGuard.get();
    }

    @Override
    protected void reset() {
        MigrationGuard.get().reset();
        JrFingerprintsConfiguration.get().clearRollback();
    }
}
