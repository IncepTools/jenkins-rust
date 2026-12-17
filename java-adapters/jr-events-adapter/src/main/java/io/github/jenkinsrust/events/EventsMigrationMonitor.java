package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import hudson.Extension;
import io.github.jenkinsrust.common.AbstractMigrationMonitor;

/**
 * Warns administrators (in <b>Manage Jenkins</b>) when a jr-events threshold is exceeded, when the
 * adapter rolled itself back to observe, when events meant for delivery are held in jr-events, or
 * when a stock webhook endpoint still receives deliveries while the adapter forwards (double
 * builds). The <b>Reset after review</b> action is inherited from {@link AbstractMigrationMonitor}
 * (jr-common-adapter). This class name is the monitor's saved ID: never rename it.
 */
@Extension
public class EventsMigrationMonitor extends AbstractMigrationMonitor {

    @Override
    public String getDisplayName() {
        return "jr-events migration health";
    }

    @Override
    public boolean isActivated() {
        return super.isActivated() || isAdapterActive() && (getHeldProblem() != null || getDoubleDeliveryProblem() != null);
    }

    @Override
    protected boolean isAdapterActive() {
        return JrEventsConfiguration.get().isActive();
    }

    @Override
    protected boolean isRolledBack() {
        return JrEventsConfiguration.get().getRolledBackTo() != null;
    }

    @Override
    @CheckForNull
    protected String thresholdProblem() {
        return EventsMigrationGuard.get().getThresholdProblem();
    }

    /** @return why events are held unacknowledged in jr-events, or null; for the view */
    @CheckForNull
    public String getHeldProblem() {
        int n = EventsStats.get().heldCount();
        return n == 0 ? null : n + " webhook(s) meant for delivery are held in jr-events, not forwarded: "
                + EventsStats.get().heldReason();
    }

    /** @return a warning about stock endpoint traffic while forwarding, or null; for the view */
    @CheckForNull
    public String getDoubleDeliveryProblem() {
        long n = EventsStats.get().stockArrivalsWhileDelivering.get();
        return n == 0 ? null : n + " webhook(s) reached a stock endpoint directly while the adapter forwards "
                + "webhooks from jr-events. Point the SCM webhooks only at jr-events, or pushes are handled twice";
    }

    /** @return the configuration, for the view */
    public JrEventsConfiguration getConfiguration() {
        return JrEventsConfiguration.get();
    }

    /** @return the guard, for the view */
    public EventsMigrationGuard getGuard() {
        return EventsMigrationGuard.get();
    }

    @Override
    protected void reset() {
        EventsMigrationGuard.get().reset();
        EventsStats.get().stockArrivalsWhileDelivering.set(0);
        ObservationLedger.get().reset();
        JrEventsConfiguration.get().clearRollback();
    }
}
