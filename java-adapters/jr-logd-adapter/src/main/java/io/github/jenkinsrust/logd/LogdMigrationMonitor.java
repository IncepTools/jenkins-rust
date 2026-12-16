package io.github.jenkinsrust.logd;

import hudson.Extension;
import hudson.model.AdministrativeMonitor;
import java.io.IOException;
import jenkins.model.Jenkins;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.StaplerResponse2;
import org.kohsuke.stapler.interceptor.RequirePOST;

/**
 * Warns administrators (in <b>Manage Jenkins</b>) when the jr-logd copy mismatch or incomplete
 * rate is over its threshold, or when the adapter rolled itself back one stage.
 */
@Extension
public class LogdMigrationMonitor extends AdministrativeMonitor {

    @Override
    public String getDisplayName() {
        return "jr-logd migration health";
    }

    @Override
    public boolean isActivated() {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        return cfg.isActive() && (cfg.getRolledBackTo() != null || MigrationGuard.get().getThresholdProblem() != null);
    }

    /** @return the configuration, for the view */
    public JrLogdConfiguration getConfiguration() {
        return JrLogdConfiguration.get();
    }

    /** @return the guard, for the view */
    public MigrationGuard getGuard() {
        return MigrationGuard.get();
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

    void reset() {
        MigrationGuard.get().reset();
        JrLogdConfiguration.get().clearRollback();
    }
}
