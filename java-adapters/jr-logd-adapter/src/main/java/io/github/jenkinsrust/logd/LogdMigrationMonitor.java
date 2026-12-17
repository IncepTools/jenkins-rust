package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import hudson.Extension;
import io.github.jenkinsrust.common.AbstractMigrationMonitor;

/**
 * Warns administrators (in <b>Manage Jenkins</b>) when the jr-logd copy mismatch or incomplete
 * rate is over its threshold, or when the adapter rolled itself back one stage. The
 * <b>Reset after review</b> action is inherited from {@link AbstractMigrationMonitor}
 * (jr-common-adapter). This class name is the monitor's saved ID: never rename it.
 */
@Extension
public class LogdMigrationMonitor extends AbstractMigrationMonitor {

    @Override
    public String getDisplayName() {
        return "jr-logd migration health";
    }

    @Override
    protected boolean isAdapterActive() {
        return JrLogdConfiguration.get().isActive();
    }

    @Override
    protected boolean isRolledBack() {
        return JrLogdConfiguration.get().getRolledBackTo() != null;
    }

    @Override
    @CheckForNull
    protected String thresholdProblem() {
        return MigrationGuard.get().getThresholdProblem();
    }

    /** @return the configuration, for the view */
    public JrLogdConfiguration getConfiguration() {
        return JrLogdConfiguration.get();
    }

    /** @return the guard, for the view */
    public MigrationGuard getGuard() {
        return MigrationGuard.get();
    }

    @Override
    protected void reset() {
        MigrationGuard.get().reset();
        JrLogdConfiguration.get().clearRollback();
    }
}
