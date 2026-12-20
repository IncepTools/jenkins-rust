package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.common.RollbackGuard;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Watches the outcome of every copy and every stage 2 comparison since the last reset, and applies
 * the automatic rollback rule of docs/10-migration-plan.md §10.3: past a threshold, the adapter
 * drops back one stage by itself and {@link FingerprintsMigrationMonitor} warns administrators. The
 * counting and the rule are shared ({@link RollbackGuard}, jr-common-adapter); this class names the
 * events and connects the guard to {@link JrFingerprintsConfiguration}.
 *
 * <ul>
 *   <li>Mismatch rate: (copies that read back different + compared fingerprints that differ) /
 *       (verified copies + compared fingerprints).</li>
 *   <li>Incomplete rate: failed or dropped copies / all finished copies, once at least
 *       {@link JrFingerprintsConfiguration#getMinCopiesForRates()} copies finished.</li>
 * </ul>
 *
 * <p>One exception: once {@link JrFingerprintStorage} is the selected fingerprint storage, the
 * stage is <b>not</b> dropped automatically. Core has already moved fingerprints out of the stock
 * files by then (it deletes the stock copy after every save to another storage), so there is no
 * stock copy to fall back to. The monitor still shows the problem.
 */
public final class MigrationGuard {

    private static final Logger LOGGER = Logger.getLogger(MigrationGuard.class.getName());
    private static final MigrationGuard INSTANCE = new MigrationGuard();

    private final AtomicBoolean refusalLogged = new AtomicBoolean();

    private final RollbackGuard guard = new RollbackGuard(new RollbackGuard.Policy() {
        @Override
        public double mismatchThresholdPercent() {
            return JrFingerprintsConfiguration.get().getMismatchThresholdPercent();
        }

        @Override
        public double incompleteThresholdPercent() {
            return JrFingerprintsConfiguration.get().getIncompleteThresholdPercent();
        }

        @Override
        public int minOutcomesForRates() {
            return JrFingerprintsConfiguration.get().getMinCopiesForRates();
        }

        @Override
        public boolean autoRollback() {
            return JrFingerprintsConfiguration.get().isAutoRollback();
        }

        @Override
        public String serviceProblem() {
            return FingerprintsConnection.get().serviceProblem();
        }

        @Override
        public void restartServiceWindows(boolean afterRollback) {
            FingerprintsConnection.get().restartServiceWindows(afterRollback);
        }

        @Override
        public boolean rollBackOneStage(@NonNull String why) {
            JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
            if (JrFingerprintStorage.isSelected()) {
                if (refusalLogged.compareAndSet(false, true)) {
                    LOGGER.log(Level.WARNING, "jr-fingerprints adapter: {0}. Not rolling back automatically: "
                            + "jr-fingerprints is the selected fingerprint storage and holds the only copy "
                            + "of migrated fingerprints", why);
                }
                return false;
            }
            Mode from = cfg.getEffectiveMode();
            Mode to = from.lower();
            if (to == null) {
                return false;
            }
            cfg.rollBack(from, to, why);
            LOGGER.log(Level.WARNING, "jr-fingerprints adapter rolled back from {0} to {1}: {2}",
                    new Object[] {from, to, why});
            return true;
        }
    });

    private MigrationGuard() {}

    /** @return the process-wide guard */
    public static MigrationGuard get() {
        return INSTANCE;
    }

    void recordMatch() {
        guard.recordMatch();
    }

    void recordMismatch(String id, String detail) {
        guard.recordMismatch("copy of fingerprint " + id + " " + detail);
    }

    void recordIncomplete(String id, String reason) {
        guard.recordIncomplete("copy of fingerprint " + id + " failed (" + reason + ")");
    }

    void recordCompared(String id, boolean equal) {
        guard.recordComparedRead(equal, "fingerprint " + id + " in jr-fingerprints differs from the stock file");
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
        refusalLogged.set(false);
    }
}
