package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealthProbe;

/** Probes jr-events every 30 seconds while the adapter is on. */
@Extension
public class EventsHealthProbe extends ServiceHealthProbe {

    /** Creates the periodic work. */
    public EventsHealthProbe() {
        super("jr-events health probe");
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return EventsConnection.get();
    }

    @Override
    protected void checkRollbackTriggers() {
        EventsMigrationGuard.get().checkServiceTriggers();
    }
}
