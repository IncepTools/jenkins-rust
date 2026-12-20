package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Counts the outcome of every copy and every compared read since the last reset, and applies the
 * automatic rollback rule of docs/10-migration-plan.md §10.3: past a threshold, the adapter drops
 * back one stage by itself.
 *
 * <ul>
 *   <li>Mismatch rate: (copy mismatches + read mismatches) / (verified copies + compared reads).
 *       With a threshold of 0 %, any mismatch trips it, as §10.3 asks for stage 2.</li>
 *   <li>Incomplete rate: abandoned copies / all finished copies, once at least
 *       {@link Policy#minOutcomesForRates()} copies finished.</li>
 *   <li>Service triggers: version mismatch, error rate over 5 minutes and p99 latency over
 *       15 minutes, from {@link Policy#serviceProblem()} (normally
 *       {@link ServiceConnection#serviceProblem()}). They are judged at every event and at
 *       {@link #checkServiceTriggers()}, which the health probe calls every 30 seconds, so they
 *       also fire while the service is down and the adapter makes no other call.</li>
 * </ul>
 *
 * <p>After an automatic rollback the counters and the service windows start again, so the lower
 * stage is judged on its own evidence. Nothing ever moves a stage up: the rollback stays until an
 * administrator resets it ({@link #reset()}).
 *
 * <p>An adapter holds one guard and describes each event in its own words. The thresholds and the
 * stage change come from its {@link Policy}, read at each event, so a configuration change applies
 * at once. Never does I/O itself; the policy may save the configuration file.
 */
public final class RollbackGuard {

    /** Where the guard reads its thresholds and how it drops a stage. */
    public interface Policy {
        /** @return mismatch rate (percent) above which the adapter rolls back */
        double mismatchThresholdPercent();

        /** @return incomplete-copy rate (percent) above which the adapter rolls back */
        double incompleteThresholdPercent();

        /** @return finished copies needed before the incomplete rate is judged */
        int minOutcomesForRates();

        /** @return whether a threshold drops one stage automatically */
        boolean autoRollback();

        /**
         * Drops one stage below the stage in force, records why, and logs it.
         *
         * @param why the threshold problem and the last event
         * @return true if a stage was dropped; false at the lowest stage
         */
        boolean rollBackOneStage(@NonNull String why);

        /**
         * The first service trigger exceeded (version mismatch, error rate, p99 latency). Must not
         * do network I/O.
         *
         * @return the problem, or null. Default: none.
         */
        @CheckForNull
        default String serviceProblem() {
            return null;
        }

        /**
         * Starts new windows for the service triggers.
         *
         * @param afterRollback true after an automatic rollback, false after a reset
         */
        default void restartServiceWindows(boolean afterRollback) {}
    }

    private final Policy policy;
    private final AtomicLong matched = new AtomicLong();
    private final AtomicLong mismatched = new AtomicLong();
    private final AtomicLong incomplete = new AtomicLong();
    private final AtomicLong compared = new AtomicLong();
    private final AtomicLong readMismatched = new AtomicLong();
    private volatile String lastProblem;

    /** @param policy thresholds and stage change */
    public RollbackGuard(@NonNull Policy policy) {
        this.policy = policy;
    }

    /** A copy was verified identical. */
    public void recordMatch() {
        matched.incrementAndGet();
        evaluate(null);
    }

    /** @param event what differed, in the adapter's words */
    public void recordMismatch(@NonNull String event) {
        mismatched.incrementAndGet();
        evaluate(event);
    }

    /** @param event what was abandoned and why, in the adapter's words */
    public void recordIncomplete(@NonNull String event) {
        incomplete.incrementAndGet();
        evaluate(event);
    }

    /**
     * @param equal whether the compared read was identical
     * @param eventIfDifferent the event, in the adapter's words, used when it was not
     */
    public void recordComparedRead(boolean equal, @NonNull String eventIfDifferent) {
        compared.incrementAndGet();
        if (equal) {
            evaluate(null);
        } else {
            readMismatched.incrementAndGet();
            evaluate(eventIfDifferent);
        }
    }

    /** @return the mismatch rate in percent since the last reset */
    public double getMismatchRatePercent() {
        long bad = mismatched.get() + readMismatched.get();
        long samples = matched.get() + mismatched.get() + compared.get();
        return samples == 0 ? 0 : 100.0 * bad / samples;
    }

    /** @return the incomplete rate in percent since the last reset */
    public double getIncompleteRatePercent() {
        long outcomes = matched.get() + mismatched.get() + incomplete.get();
        return outcomes == 0 ? 0 : 100.0 * incomplete.get() / outcomes;
    }

    /** @return the first threshold currently exceeded, or null */
    @CheckForNull
    public String getThresholdProblem() {
        long bad = mismatched.get() + readMismatched.get();
        if (bad > 0 && getMismatchRatePercent() > policy.mismatchThresholdPercent()) {
            return String.format(Locale.ROOT, "mismatch rate %.2f %% (%d of %d) is above %.2f %%",
                    getMismatchRatePercent(), bad, matched.get() + mismatched.get() + compared.get(),
                    policy.mismatchThresholdPercent());
        }
        long outcomes = matched.get() + mismatched.get() + incomplete.get();
        if (outcomes >= policy.minOutcomesForRates() && incomplete.get() > 0
                && getIncompleteRatePercent() > policy.incompleteThresholdPercent()) {
            return String.format(Locale.ROOT, "incomplete copy rate %.2f %% (%d of %d) is above %.2f %%",
                    getIncompleteRatePercent(), incomplete.get(), outcomes, policy.incompleteThresholdPercent());
        }
        return policy.serviceProblem();
    }

    /**
     * Judges the service triggers without a new event. Called by the health probe; never does
     * network I/O (a rollback saves the configuration file).
     */
    public void checkServiceTriggers() {
        evaluate(null);
    }

    /** @return the last event that tripped a threshold, or null */
    @CheckForNull
    public String getLastProblem() {
        return lastProblem;
    }

    private void evaluate(@CheckForNull String event) {
        String problem = getThresholdProblem();
        if (problem == null) {
            return;
        }
        String why = problem + (event == null ? "" : "; last event: " + event);
        lastProblem = why;
        if (policy.autoRollback() && policy.rollBackOneStage(why)) {
            // The lower stage is judged on its own evidence: without a new window, the next
            // harmless event would trip the same old mismatch again and drop another stage.
            // The administrative monitor stays visible through the recorded rollback.
            clearCounters();
            policy.restartServiceWindows(true);
        }
    }

    /** Starts a new observation window (after an administrator reviewed the problem). */
    public void reset() {
        clearCounters();
        lastProblem = null;
        policy.restartServiceWindows(false);
    }

    private void clearCounters() {
        matched.set(0);
        mismatched.set(0);
        incomplete.set(0);
        compared.set(0);
        readMismatched.set(0);
    }
}
