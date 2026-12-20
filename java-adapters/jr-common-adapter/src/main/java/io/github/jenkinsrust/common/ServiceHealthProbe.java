package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.AsyncPeriodicWork;
import hudson.model.TaskListener;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;

/**
 * Probes a service every 30 seconds while its adapter is on, so build-time decisions can read the
 * cached health without waiting on the network. After each probe it judges the service rollback
 * triggers ({@link RollbackGuard#checkServiceTriggers()}), so they fire even when no other call is
 * made. The subclass is the {@code @Extension}.
 */
public abstract class ServiceHealthProbe extends AsyncPeriodicWork {

    /** @param name the name of the periodic work, for example "jr-logd health probe" */
    protected ServiceHealthProbe(@NonNull String name) {
        super(name);
    }

    /** @return the connection to probe */
    protected abstract @NonNull ServiceConnection connection();

    /** Judges the adapter's rollback triggers; normally its guard's {@link RollbackGuard#checkServiceTriggers()}. */
    protected abstract void checkRollbackTriggers();

    @Override
    public long getRecurrencePeriod() {
        return TimeUnit.SECONDS.toMillis(30);
    }

    @Override
    protected void execute(TaskListener listener) {
        connection().probe();
        checkRollbackTriggers();
    }

    @Override
    protected Level getNormalLoggingLevel() {
        return Level.FINEST;
    }
}
