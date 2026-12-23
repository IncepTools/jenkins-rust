package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.common.RollbackGuard;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Applies the automatic rollback rule of docs/10-migration-plan.md §10.3 to the jr-events adapter.
 * The counting and the rule are shared ({@link RollbackGuard}, jr-common-adapter); this class names
 * the events and connects the guard to {@link JrEventsConfiguration}.
 *
 * <ul>
 *   <li>{@link Mode#DELIVER}: a forward the endpoint accepted (2xx) is a match; one it rejected
 *       (any other HTTP status) is a mismatch; one that failed (timeout, I/O error, after retries)
 *       is incomplete. Past a threshold the adapter drops to {@link Mode#OBSERVE}, where events
 *       meant for delivery stay queued in jr-events instead of being forwarded.</li>
 *   <li>{@link Mode#NATIVE}: an event a {@link NativeEventFactory} built and the adapter fired is a
 *       match; a factory or firing failure is incomplete; forwards of the events no factory took
 *       count as in {@link Mode#DELIVER}. Past a threshold the adapter drops to {@link Mode#DELIVER},
 *       which forwards every event to the plugin endpoints.</li>
 *   <li>{@link Mode#OBSERVE}: each comparison with the stock endpoints counts as a compared read
 *       (equal, or seen by one side only). There is no lower stage, so a threshold only shows the
 *       {@link EventsMigrationMonitor}.</li>
 * </ul>
 */
public final class EventsMigrationGuard {

    private static final Logger LOGGER = Logger.getLogger(EventsMigrationGuard.class.getName());
    private static final EventsMigrationGuard INSTANCE = new EventsMigrationGuard();

    private final RollbackGuard guard = new RollbackGuard(new RollbackGuard.Policy() {
        @Override
        public double mismatchThresholdPercent() {
            return JrEventsConfiguration.get().getMismatchThresholdPercent();
        }

        @Override
        public double incompleteThresholdPercent() {
            return JrEventsConfiguration.get().getIncompleteThresholdPercent();
        }

        @Override
        public int minOutcomesForRates() {
            return JrEventsConfiguration.get().getMinEventsForRates();
        }

        @Override
        public boolean autoRollback() {
            return JrEventsConfiguration.get().isAutoRollback();
        }

        @Override
        public String serviceProblem() {
            return EventsConnection.get().serviceProblem();
        }

        @Override
        public void restartServiceWindows(boolean afterRollback) {
            EventsConnection.get().restartServiceWindows(afterRollback);
        }

        @Override
        public boolean rollBackOneStage(@NonNull String why) {
            JrEventsConfiguration cfg = JrEventsConfiguration.get();
            Mode from = cfg.getEffectiveMode();
            Mode to = from.lower();
            if (to == null) {
                return false;
            }
            cfg.rollBack(from, to, why);
            LOGGER.log(Level.WARNING, "jr-events adapter rolled back from {0} to {1}: {2}. {3}", new Object[] {from,
                to, why, to == Mode.OBSERVE ? "Events meant for delivery now stay queued in jr-events"
                        : "Events are now forwarded to the SCM plugin endpoints"});
            return true;
        }
    });

    private EventsMigrationGuard() {}

    /** @return the process-wide guard */
    public static EventsMigrationGuard get() {
        return INSTANCE;
    }

    /*
     * Forward and native outcomes come from several forwarder threads at once. Each is judged
     * against the stage that produced it: once that stage was left (a rollback, or an
     * administrator's change), its late outcomes are no longer evidence, so two failures that
     * were in flight together drop one stage, not two. Recording is serialised so that a
     * judgement and the rollback it causes are one step.
     */

    synchronized void recordForwarded(@NonNull Mode handledIn) {
        if (current(handledIn)) {
            guard.recordMatch();
        }
    }

    synchronized void recordRejected(@NonNull String event, int status, @NonNull Mode handledIn) {
        if (current(handledIn)) {
            guard.recordMismatch("forward of " + event + " was answered HTTP " + status);
        }
    }

    synchronized void recordForwardFailed(@NonNull String event, @NonNull String reason, @NonNull Mode handledIn) {
        if (current(handledIn)) {
            guard.recordIncomplete("forward of " + event + " failed (" + reason + ")");
        }
    }

    synchronized void recordNativeFired(@NonNull Mode handledIn) {
        if (current(handledIn)) {
            guard.recordMatch();
        }
    }

    synchronized void recordNativeFailed(@NonNull String event, @NonNull String reason, @NonNull Mode handledIn) {
        if (current(handledIn)) {
            guard.recordIncomplete("native delivery of " + event + " failed (" + reason + ")");
        }
    }

    private static boolean current(Mode handledIn) {
        return JrEventsConfiguration.get().getEffectiveMode() == handledIn;
    }

    /**
     * A comparison of observed webhooks; counts only while the effective stage is
     * {@link Mode#OBSERVE}, where it is the evidence for moving on.
     */
    void recordObserved(boolean equal, @NonNull String detail) {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        if (cfg.isActive() && cfg.getEffectiveMode() == Mode.OBSERVE) {
            guard.recordComparedRead(equal, detail);
        }
    }

    /**
     * Judges the service triggers (version mismatch, error rate, p99 latency); called by the health
     * probe every 30 seconds.
     */
    void checkServiceTriggers() {
        guard.checkServiceTriggers();
    }

    /** @return the mismatch rate in percent since the last reset */
    public double getMismatchRatePercent() {
        return guard.getMismatchRatePercent();
    }

    /** @return the incomplete rate in percent since the last reset */
    public double getIncompleteRatePercent() {
        return guard.getIncompleteRatePercent();
    }

    /** @return the first threshold currently exceeded, or null */
    @CheckForNull
    public String getThresholdProblem() {
        return guard.getThresholdProblem();
    }

    /** @return the last event that tripped a threshold, or null */
    @CheckForNull
    public String getLastProblem() {
        return guard.getLastProblem();
    }

    /** Starts a new observation window (after an administrator reviewed the problem). */
    public void reset() {
        guard.reset();
    }
}
