package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import java.util.Locale;
import java.util.concurrent.TimeUnit;
import java.util.function.LongSupplier;

/**
 * The evidence for the three service rollback triggers of docs/10-migration-plan.md §10.3 that do
 * not come from comparing data: service error rate, p99 latency, and version mismatch between
 * adapter and service. One per {@link ServiceConnection}.
 *
 * <ul>
 *   <li><b>Error rate.</b> Every gRPC call the adapter makes, and every health probe, is a sample;
 *       a failed one is flagged ({@link ServiceConnection#isServiceError}). The rate is judged
 *       once the window holds at least {@link Settings#minCalls()} samples. A service that
 *       answers nothing is also judged without that minimum: when every call failed for a whole
 *       window (the probe alone makes one call every 30 s), the error rate is 100 %.</li>
 *   <li><b>p99 latency.</b> Unary control-plane calls that got an answer are samples. A sample is
 *       flagged when it took longer than budget × multiplier, the limit in force when it was
 *       recorded. With nearest-rank p99, the p99 is above the limit exactly when more than 1 % of
 *       the samples are flagged ({@code 100 × flagged > total}), so no histogram is needed.</li>
 *   <li><b>Version mismatch.</b> The last health probe found the service {@code INCOMPATIBLE}
 *       (the minimum-version check), or a call within the error window was answered
 *       {@code UNIMPLEMENTED}.</li>
 * </ul>
 *
 * <p>After an automatic rollback ({@link #restart(boolean, Settings)} with {@code true}) every
 * window starts empty and each trigger is held off for one of its own windows, so a lower stage
 * drops further only on a full window of its own evidence. Memory is fixed (two
 * {@link SlidingWindowCounter}s). Every method takes a private lock for a few arithmetic steps and
 * never does I/O.
 */
public final class ServiceCallMonitor {

    /** Thresholds and windows; read from the adapter's configuration at each call. */
    public record Settings(double errorRateThresholdPercent, int errorWindowMinutes, long latencyBudgetMillis,
            double latencyBudgetMultiplier, int latencyWindowMinutes, int minCalls) {

        long errorWindowNanos() {
            return TimeUnit.MINUTES.toNanos(Math.max(1, errorWindowMinutes));
        }

        long latencyWindowNanos() {
            return TimeUnit.MINUTES.toNanos(Math.max(1, latencyWindowMinutes));
        }

        /** @return the p99 limit in nanoseconds: budget × multiplier */
        long latencyLimitNanos() {
            return (long) (TimeUnit.MILLISECONDS.toNanos(Math.max(1, latencyBudgetMillis))
                    * Math.max(1.0, latencyBudgetMultiplier));
        }
    }

    private final LongSupplier clock;
    private final Object lock = new Object();

    private SlidingWindowCounter errors;
    private SlidingWindowCounter latency;
    private long latestNanos;
    private boolean anyTime;

    private boolean failing;
    private long failingSince;
    private long lastCallAt;
    private boolean anyCall;
    private String lastFailure;

    private String probeVersionProblem;
    private String callVersionProblem;
    private long callVersionAt;

    private boolean holding;
    private long restartedAt;

    /** @param clock monotonic nanoseconds, normally {@code System::nanoTime}; tests inject their own */
    public ServiceCallMonitor(@NonNull LongSupplier clock) {
        this.clock = clock;
    }

    /** @return the current time, never earlier than a time already seen. Call with the lock held. */
    private long now() {
        long t = clock.getAsLong();
        if (anyTime && t - latestNanos < 0) {
            return latestNanos;
        }
        latestNanos = t;
        anyTime = true;
        return t;
    }

    /** @return the clock, for measuring a call's duration */
    long nanoTime() {
        return clock.getAsLong();
    }

    private void ensureWindows(Settings s) {
        long ew = s.errorWindowNanos();
        if (errors == null || errors.windowNanos() != ew) {
            errors = new SlidingWindowCounter(ew, SlidingWindowCounter.DEFAULT_BUCKETS);
        }
        long lw = s.latencyWindowNanos();
        if (latency == null || latency.windowNanos() != lw) {
            latency = new SlidingWindowCounter(lw, SlidingWindowCounter.DEFAULT_BUCKETS);
        }
    }

    /**
     * Records one finished call.
     *
     * @param s the settings in force
     * @param failed whether the service failed it
     * @param failure what failed, for the message; ignored when it did not fail
     * @param measureLatency whether the duration is a latency sample
     * @param durationNanos how long the call took
     */
    public void recordCall(@NonNull Settings s, boolean failed, @CheckForNull String failure, boolean measureLatency,
            long durationNanos) {
        synchronized (lock) {
            long t = now();
            ensureWindows(s);
            errors.record(t, failed);
            if (failed) {
                // A failure streak is evidence only while calls keep coming: after a gap longer
                // than the window, it starts again.
                if (!failing || !anyCall || t - lastCallAt > s.errorWindowNanos()) {
                    failing = true;
                    failingSince = t;
                }
                lastFailure = failure;
            } else {
                failing = false;
                if (measureLatency) {
                    latency.record(t, durationNanos > s.latencyLimitNanos());
                }
            }
            lastCallAt = t;
            anyCall = true;
        }
    }

    /**
     * Records the outcome of a health probe that reached a verdict on availability.
     *
     * @param s the settings in force
     * @param ok whether the service was reachable and serving
     * @param detail the problem when it was not
     */
    public void recordProbe(@NonNull Settings s, boolean ok, @CheckForNull String detail) {
        recordCall(s, !ok, detail, false, 0);
    }

    /**
     * @param detail why the last health probe found the service incompatible, or null once a probe
     *     found it compatible
     */
    public void setProbeVersionProblem(@CheckForNull String detail) {
        synchronized (lock) {
            probeVersionProblem = detail;
        }
    }

    /** @param detail a call answered {@code UNIMPLEMENTED}: the service is older than the adapter */
    public void recordUnimplemented(@NonNull String detail) {
        synchronized (lock) {
            callVersionProblem = detail;
            callVersionAt = now();
        }
    }

    /**
     * Starts new windows.
     *
     * @param afterRollback true after an automatic rollback: each trigger is then held off for one
     *     of its windows. False when an administrator reset: triggers are judged at once.
     * @param s the settings in force
     */
    public void restart(boolean afterRollback, @NonNull Settings s) {
        synchronized (lock) {
            long t = now();
            ensureWindows(s);
            errors.clear();
            latency.clear();
            callVersionProblem = null;
            if (failing) {
                failingSince = t;
            }
            holding = afterRollback;
            restartedAt = t;
        }
    }

    private boolean held(long t, long windowNanos) {
        return holding && t - restartedAt < windowNanos;
    }

    /**
     * @param s the settings in force
     * @param service the service's name, for the message
     * @return the first trigger exceeded (version mismatch, error rate, p99 latency), or null
     */
    @CheckForNull
    public String problem(@NonNull Settings s, @NonNull String service) {
        synchronized (lock) {
            long t = now();
            ensureWindows(s);
            long ew = s.errorWindowNanos();
            if (!held(t, ew)) {
                if (probeVersionProblem != null) {
                    return "version mismatch between adapter and service: " + probeVersionProblem;
                }
                if (callVersionProblem != null && t - callVersionAt <= ew) {
                    return "version mismatch between adapter and service: " + callVersionProblem;
                }
            }
            SlidingWindowCounter.Counts e = errors.counts(t);
            if (!held(t, ew)) {
                if (failing && t - failingSince >= ew && e.flagged() > 0) {
                    return String.format(Locale.ROOT,
                            "service error rate 100 %% over the last %d min: %s failed every call (%d) for the "
                                    + "whole window; last error: %s",
                            minutes(ew), service, e.flagged(), lastFailure);
                }
                if (e.total() >= s.minCalls() && e.flagged() > 0
                        && 100.0 * e.flagged() / e.total() > s.errorRateThresholdPercent()) {
                    return String.format(Locale.ROOT,
                            "service error rate %.2f %% (%d of %d calls in the last %d min) is above %.2f %%; "
                                    + "last error: %s",
                            100.0 * e.flagged() / e.total(), e.flagged(), e.total(), minutes(ew),
                            s.errorRateThresholdPercent(), lastFailure);
                }
            }
            long lw = s.latencyWindowNanos();
            if (!held(t, lw)) {
                SlidingWindowCounter.Counts l = latency.counts(t);
                if (l.total() >= s.minCalls() && 100 * l.flagged() > l.total()) {
                    return String.format(Locale.ROOT,
                            "p99 latency is above %s (%s × the %d ms budget): %d of %d calls (%.2f %%) in the "
                                    + "last %d min took longer",
                            millis(s.latencyLimitNanos()), plain(s.latencyBudgetMultiplier()),
                            s.latencyBudgetMillis(), l.flagged(), l.total(), 100.0 * l.flagged() / l.total(),
                            minutes(lw));
                }
            }
            return null;
        }
    }

    /**
     * @param s the settings in force
     * @return the window counts in one line, for the configuration page
     */
    @NonNull
    public String describe(@NonNull Settings s) {
        synchronized (lock) {
            long t = now();
            ensureWindows(s);
            SlidingWindowCounter.Counts e = errors.counts(t);
            SlidingWindowCounter.Counts l = latency.counts(t);
            return String.format(Locale.ROOT,
                    "%d of %d calls failed in the last %d min; %d of %d timed calls took longer than %s in the "
                            + "last %d min",
                    e.flagged(), e.total(), minutes(s.errorWindowNanos()), l.flagged(), l.total(),
                    millis(s.latencyLimitNanos()), minutes(s.latencyWindowNanos()));
        }
    }

    private static long minutes(long nanos) {
        return TimeUnit.NANOSECONDS.toMinutes(nanos);
    }

    private static String millis(long nanos) {
        return plain(nanos / 1_000_000.0) + " ms";
    }

    private static String plain(double v) {
        return v == Math.rint(v) ? Long.toString((long) v) : String.format(Locale.ROOT, "%.2f", v);
    }
}
