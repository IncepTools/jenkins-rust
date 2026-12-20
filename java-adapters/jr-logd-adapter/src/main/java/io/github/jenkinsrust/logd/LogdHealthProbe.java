package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealthProbe;

/**
 * Probes jr-logd every 30 seconds while the adapter is on, so new builds can pick stock
 * storage without waiting on the network.
 */
@Extension
public class LogdHealthProbe extends ServiceHealthProbe {

    /** Creates the periodic work. */
    public LogdHealthProbe() {
        super("jr-logd health probe");
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return LogdConnection.get();
    }

    @Override
    protected void checkRollbackTriggers() {
        MigrationGuard.get().checkServiceTriggers();
    }
}
