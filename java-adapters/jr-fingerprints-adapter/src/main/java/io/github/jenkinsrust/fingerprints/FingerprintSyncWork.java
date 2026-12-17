package io.github.jenkinsrust.fingerprints;

import hudson.Extension;
import hudson.model.AsyncPeriodicWork;
import hudson.model.TaskListener;
import java.util.concurrent.TimeUnit;

/**
 * Runs {@link FingerprintSync} once a day while the adapter is on. Its log is in
 * {@code $JENKINS_HOME/logs/tasks/jr-fingerprints sync.log}, like other periodic work.
 */
@Extension
public class FingerprintSyncWork extends AsyncPeriodicWork {

    /** Creates the periodic work. */
    public FingerprintSyncWork() {
        super("jr-fingerprints sync");
    }

    @Override
    public long getRecurrencePeriod() {
        return TimeUnit.DAYS.toMillis(1);
    }

    @Override
    protected void execute(TaskListener listener) {
        if (JrFingerprintsConfiguration.get().isActive()) {
            FingerprintSync.run(listener);
        }
    }
}
