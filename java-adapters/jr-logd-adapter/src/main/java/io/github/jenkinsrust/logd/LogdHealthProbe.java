package io.github.jenkinsrust.logd;

import hudson.Extension;
import hudson.model.AsyncPeriodicWork;
import hudson.model.TaskListener;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;

/**
 * Probes jr-logd every 30 seconds while the adapter is on, so new builds can pick stock
 * storage without waiting on the network.
 */
@Extension
public class LogdHealthProbe extends AsyncPeriodicWork {

    /** Creates the periodic work. */
    public LogdHealthProbe() {
        super("jr-logd health probe");
    }

    @Override
    public long getRecurrencePeriod() {
        return TimeUnit.SECONDS.toMillis(30);
    }

    @Override
    protected void execute(TaskListener listener) {
        LogdConnection.get().probe();
    }

    @Override
    protected Level getNormalLoggingLevel() {
        return Level.FINEST;
    }
}
