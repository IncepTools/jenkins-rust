package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.common.RollbackGuard;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Watches the outcome of every build's copy and every stage 2 compared read since the last reset,
 * and applies the automatic rollback rule of docs/10-migration-plan.md §10.3: past a threshold,
 * the adapter drops back one stage by itself and {@link ArtifactsMigrationMonitor} warns
 * administrators. The counting and the rule are shared ({@link RollbackGuard}, jr-common-adapter);
 * this class names the events and connects the guard to {@link JrArtifactsConfiguration}.
 *
 * <ul>
 *   <li>Mismatch rate: (copy mismatches + read mismatches) / (verified copies + compared reads).
 *       With the default threshold of 0 %, any mismatch trips it, as §10.3 asks for stage 2.
 *       A {@code DATA_LOSS} answer from jr-artifacts in stage 3 counts as a read mismatch.</li>
 *   <li>Incomplete rate: abandoned copies / all finished copies, once at least
 *       {@link JrArtifactsConfiguration#getMinBuildsForRates()} copies finished.</li>
 * </ul>
 */
public final class ArtifactsMigrationGuard {

    private static final Logger LOGGER = Logger.getLogger(ArtifactsMigrationGuard.class.getName());
    private static final ArtifactsMigrationGuard INSTANCE = new ArtifactsMigrationGuard();

    private final RollbackGuard guard = new RollbackGuard(new RollbackGuard.Policy() {
        @Override
        public double mismatchThresholdPercent() {
            return JrArtifactsConfiguration.get().getMismatchThresholdPercent();
        }

        @Override
        public double incompleteThresholdPercent() {
            return JrArtifactsConfiguration.get().getIncompleteThresholdPercent();
        }

        @Override
        public int minOutcomesForRates() {
            return JrArtifactsConfiguration.get().getMinBuildsForRates();
        }

        @Override
        public boolean autoRollback() {
            return JrArtifactsConfiguration.get().isAutoRollback();
        }

        @Override
        public String serviceProblem() {
            return ArtifactsConnection.get().serviceProblem();
        }

        @Override
        public void restartServiceWindows(boolean afterRollback) {
            ArtifactsConnection.get().restartServiceWindows(afterRollback);
        }

        @Override
        public boolean rollBackOneStage(@NonNull String why) {
            JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
            Mode from = cfg.getEffectiveMode();
            Mode to = from.lower();
            if (to == null) {
                return false;
            }
            cfg.rollBack(from, to, why);
            LOGGER.log(Level.WARNING, "jr-artifacts adapter rolled back from {0} to {1}: {2}", new Object[] {from, to, why});
            return true;
        }
    });

    private ArtifactsMigrationGuard() {}

    /** @return the process-wide guard */
    public static ArtifactsMigrationGuard get() {
        return INSTANCE;
    }

    void recordMatch() {
        guard.recordMatch();
    }

    void recordMismatch(String build, String detail) {
        guard.recordMismatch("copy of " + build + " differs from the stock archive (" + detail + ")");
    }

    void recordIncomplete(String build, String reason) {
        guard.recordIncomplete("copy of " + build + " was abandoned (" + reason + ")");
    }

    void recordComparedRead(String build, boolean equal, String detail) {
        guard.recordComparedRead(equal, "read of " + build + " from jr-artifacts differs from the stock archive (" + detail + ")");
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
