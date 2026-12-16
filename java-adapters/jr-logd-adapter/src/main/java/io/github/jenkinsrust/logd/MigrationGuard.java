package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicLong;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Watches the outcome of every copy and every stage 2 compared read since the last reset, and
 * applies the automatic rollback rule of docs/10-migration-plan.md §10.3: past a threshold, the
 * adapter drops back one stage by itself and {@link LogdMigrationMonitor} warns administrators.
 *
 * <ul>
 *   <li>Mismatch rate: (copy mismatches + read mismatches) / (verified copies + compared reads).
 *       With the default threshold of 0 %, any mismatch trips it, as §10.3 asks for stage 2.</li>
 *   <li>Incomplete rate: abandoned copies / all finished copies, once at least
 *       {@link JrLogdConfiguration#getMinBuildsForRates()} copies finished.</li>
 * </ul>
 */
public final class MigrationGuard {

    private static final Logger LOGGER = Logger.getLogger(MigrationGuard.class.getName());
    private static final MigrationGuard INSTANCE = new MigrationGuard();

    private final AtomicLong matched = new AtomicLong();
    private final AtomicLong mismatched = new AtomicLong();
    private final AtomicLong incomplete = new AtomicLong();
    private final AtomicLong compared = new AtomicLong();
    private final AtomicLong readMismatched = new AtomicLong();
    private volatile String lastProblem;

    private MigrationGuard() {}

    /** @return the process-wide guard */
    public static MigrationGuard get() {
        return INSTANCE;
    }

    void recordMatch() {
        matched.incrementAndGet();
        evaluate(null);
    }

    void recordMismatch(String build, String detail) {
        mismatched.incrementAndGet();
        evaluate("copy of " + build + " differs from the stock log (" + detail + ")");
    }

    void recordIncomplete(String build, String reason) {
        incomplete.incrementAndGet();
        evaluate("copy of " + build + " was abandoned (" + reason + ")");
    }

    void recordComparedRead(String build, boolean equal) {
        compared.incrementAndGet();
        if (equal) {
            evaluate(null);
        } else {
            readMismatched.incrementAndGet();
            evaluate("compared read of " + build + " differs from the stock log");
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
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        long bad = mismatched.get() + readMismatched.get();
        if (bad > 0 && getMismatchRatePercent() > cfg.getMismatchThresholdPercent()) {
            return String.format(Locale.ROOT, "mismatch rate %.2f %% (%d of %d) is above %.2f %%",
                    getMismatchRatePercent(), bad, matched.get() + mismatched.get() + compared.get(),
                    cfg.getMismatchThresholdPercent());
        }
        long outcomes = matched.get() + mismatched.get() + incomplete.get();
        if (outcomes >= cfg.getMinBuildsForRates() && incomplete.get() > 0
                && getIncompleteRatePercent() > cfg.getIncompleteThresholdPercent()) {
            return String.format(Locale.ROOT, "incomplete copy rate %.2f %% (%d of %d) is above %.2f %%",
                    getIncompleteRatePercent(), incomplete.get(), outcomes, cfg.getIncompleteThresholdPercent());
        }
        return null;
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
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        if (cfg.isAutoRollback()) {
            Mode from = cfg.getEffectiveMode();
            if (from.lower() != null) {
                cfg.rollBack(from, from.lower(), why);
                LOGGER.log(Level.WARNING, "jr-logd adapter rolled back from {0} to {1}: {2}",
                        new Object[] {from, from.lower(), why});
                // The lower stage is judged on its own evidence: without a new window, the next
                // harmless event would trip the same old mismatch again and drop another stage.
                // The monitor stays visible through the recorded rollback.
                clearCounters();
            }
        }
    }

    /** Starts a new observation window (after an administrator reviewed the problem). */
    public void reset() {
        clearCounters();
        lastProblem = null;
    }

    private void clearCounters() {
        matched.set(0);
        mismatched.set(0);
        incomplete.set(0);
        compared.set(0);
        readMismatched.set(0);
    }
}
