package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import hudson.model.AdministrativeMonitor;
import java.io.IOException;
import jenkins.model.Jenkins;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.StaplerResponse2;
import org.kohsuke.stapler.interceptor.RequirePOST;

/**
 * Base of an adapter's "migration health" administrative monitor (core extension point
 * {@link AdministrativeMonitor}): shown in <b>Manage Jenkins</b> while the adapter is active and a
 * rollback threshold is exceeded or a rollback is in force, with a <b>Reset after review</b>
 * button.
 *
 * <p>The subclass is the {@code @Extension} and ships its own {@code message.jelly}. Its class
 * name is the monitor's ID, which Jenkins saves when an administrator dismisses the monitor, so
 * it must never change.
 */
public abstract class AbstractMigrationMonitor extends AdministrativeMonitor {

    /** @return whether the adapter is on and has an address */
    protected abstract boolean isAdapterActive();

    /** @return whether an automatic rollback is in force */
    protected abstract boolean isRolledBack();

    /** @return the first threshold currently exceeded, or null */
    @CheckForNull
    protected abstract String thresholdProblem();

    /** Clears the rollback and starts a new observation window. */
    protected abstract void reset();

    @Override
    public boolean isActivated() {
        return isAdapterActive() && (isRolledBack() || thresholdProblem() != null);
    }

    /**
     * Administrator reviewed the problem: clear the rollback and start a new observation window.
     *
     * @param req request
     * @param rsp response
     * @throws IOException on redirect failure
     */
    @RequirePOST
    public void doReset(StaplerRequest2 req, StaplerResponse2 rsp) throws IOException {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        reset();
        rsp.sendRedirect(req.getContextPath() + "/manage");
    }
}
