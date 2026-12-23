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
 *   <li><b>p99 latency, per call kind.</b> Calls that got an answer are samples of their
 *       {@link CallKind}: {@link CallKind#CONTROL} (the whole call) against the control budget,
 *       {@link CallKind#BULK} (time to the first response message) against the bulk budget, each
 *       in its own window. A sample is flagged when it took longer than budget × multiplier, the
 *       limit in force when it was recorded. With nearest-rank p99, the p99 is above the limit
 *       exactly when more than 1 % of the samples are flagged ({@code 100 × flagged > total}), so
 *       no histogram is needed. The trigger judges a <b>sustained</b> regression: the window must
 *       hold at least {@link Settings#minCalls()} samples of that kind, and the slow samples must
 *       fall in at least {@link #MIN_SLOW_INTERVALS} different buckets (30 s each by default), so
 *       one pause that slows every call in flight at once is not a regression.</li>
 *   <li><b>Version mismatch.</b> The last health probe found the service {@code INCOMPATIBLE}
 *       (the minimum-version check), or a call within the error window was answered
 *       {@code UNIMPLEMENTED}.</li>
 * </ul>
 *
 * <p>After an automatic rollback ({@link #restart(boolean, Settings)} with {@code true}) every
 * window starts empty and each trigger is held off for one of its own windows, so a lower stage
 * drops further only on a full window of its own evidence. Memory is fixed (three
 * {@link SlidingWindowCounter}s). Every method takes a private lock for a few arithmetic steps and
 * never does I/O.
 */
public final class ServiceCallMonitor {

    /**
     * Slow samples of one kind must fall in at least this many different buckets of the latency
     * window (30 s each with the default 15 min window) before the p99 trigger fires: a sustained
     * regression, not one burst.
     */
    public static final int MIN_SLOW_INTERVALS = 3;

    /**
     * Thresholds and windows; read from the adapter's configuration at each call.
     *
     * @param errorRateThresholdPercent error rate above which the adapter rolls back
     * @param errorWindowMinutes window of the error rate
     * @param latencyBudgetMillis p99 budget of a {@link CallKind#CONTROL} call
     * @param latencyBudgetMultiplier how many times its budget a kind's p99 may reach
     * @param latencyWindowMinutes window of the p99 latency (each kind has its own)
     * @param minCalls samples a window needs before its rate or p99 is judged
     * @param bulkLatencyBudgetMillis p99 budget of a {@link CallKind#BULK} read's time to first message
     */
    public record Settings(double errorRateThresholdPercent, int errorWindowMinutes, long latencyBudgetMillis,
            double latencyBudgetMultiplier, int latencyWindowMinutes, int minCalls, long bulkLatencyBudgetMillis) {

        /**
         * Settings with the default bulk budget, as before bulk reads were judged.
         *
         * @param errorRateThresholdPercent error rate above which the adapter rolls back
         * @param errorWindowMinutes window of the error rate
         * @param latencyBudgetMillis p99 budget of a {@link CallKind#CONTROL} call
         * @param latencyBudgetMultiplier how many times its budget a kind's p99 may reach
         * @param latencyWindowMinutes window of the p99 latency
         * @param minCalls samples a window needs before its rate or p99 is judged
         */
        public Settings(double errorRateThresholdPercent, int errorWindowMinutes, long latencyBudgetMillis,
                double latencyBudgetMultiplier, int latencyWindowMinutes, int minCalls) {
            this(errorRateThresholdPercent, errorWindowMinutes, latencyBudgetMillis, latencyBudgetMultiplier,
                    latencyWindowMinutes, minCalls, AbstractServiceConfiguration.DEFAULT_BULK_LATENCY_BUDGET_MILLIS);
        }

        long errorWindowNanos() {
            return TimeUnit.MINUTES.toNanos(Math.max(1, errorWindowMinutes));
        }

        long latencyWindowNanos() {
            return TimeUnit.MINUTES.toNanos(Math.max(1, latencyWindowMinutes));
        }

        /** @return the p99 limit of a control call in nanoseconds: budget × multiplier */
        long latencyLimitNanos() {
            return limitNanos(latencyBudgetMillis);
        }

        /** @return the p99 limit of a bulk read's time to first message in nanoseconds: budget × multiplier */
        long bulkLatencyLimitNanos() {
            return limitNanos(bulkLatencyBudgetMillis);
        }

        private long limitNanos(long budgetMillis) {
            return (long) (TimeUnit.MILLISECONDS.toNanos(Math.max(1, budgetMillis))
                    * Math.max(1.0, latencyBudgetMultiplier));
        }
    }

    private final LongSupplier clock;
    private final Object lock = new Object();

    private SlidingWindowCounter errors;
    private SlidingWindowCounter latency;
    private SlidingWindowCounter bulkLatency;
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
        if (bulkLatency == null || bulkLatency.windowNanos() != lw) {
            bulkLatency = new SlidingWindowCounter(lw, SlidingWindowCounter.DEFAULT_BUCKETS);
        }
    }

    /**
     * Records one finished call.
     *
     * @param s the settings in force
     * @param failed whether the service failed it
     * @param failure what failed, for the message; ignored when it did not fail
     * @param measureLatency whether the duration is a {@link CallKind#CONTROL} latency sample
     * @param durationNanos how long the call took
     */
    public void recordCall(@NonNull Settings s, boolean failed, @CheckForNull String failure, boolean measureLatency,
            long durationNanos) {
        recordCall(s, failed, failure, measureLatency ? CallKind.CONTROL : CallKind.UNTIMED, durationNanos);
    }

    /**
     * Records one finished call.
     *
     * @param s the settings in force
     * @param failed whether the service failed it
     * @param failure what failed, for the message; ignored when it did not fail
     * @param kind how its time is judged
     * @param latencyNanos the latency sample of that kind: the whole call for
     *     {@link CallKind#CONTROL}, the time to the first response message for {@link CallKind#BULK};
     *     ignored for {@link CallKind#UNTIMED}
     */
    public void recordCall(@NonNull Settings s, boolean failed, @CheckForNull String failure, @NonNull CallKind kind,
            long latencyNanos) {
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
                if (kind == CallKind.CONTROL) {
                    latency.record(t, latencyNanos > s.latencyLimitNanos());
                } else if (kind == CallKind.BULK) {
                    bulkLatency.record(t, latencyNanos > s.bulkLatencyLimitNanos());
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
        recordCall(s, !ok, detail, CallKind.UNTIMED, 0);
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
            bulkLatency.clear();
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
     * @return the first trigger exceeded (version mismatch, error rate, control p99, bulk p99), or null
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
                String control = latencyProblem(latency, t, s, "p99 latency", "calls", s.latencyLimitNanos(),
                        s.latencyBudgetMillis(), "");
                if (control != null) {
                    return control;
                }
                return latencyProblem(bulkLatency, t, s, "p99 time to first byte of bulk reads", "reads",
                        s.bulkLatencyLimitNanos(), s.bulkLatencyBudgetMillis(), "bulk ");
            }
            return null;
        }
    }

    /** The p99 rule of one kind; call with the lock held. */
    @CheckForNull
    private static String latencyProblem(SlidingWindowCounter w, long t, Settings s, String what, String samples,
            long limitNanos, long budgetMillis, String budgetName) {
        SlidingWindowCounter.Counts l = w.counts(t);
        if (l.total() < s.minCalls() || 100 * l.flagged() <= l.total()) {
            return null;
        }
        int intervals = w.flaggedBuckets(t);
        if (intervals < MIN_SLOW_INTERVALS) {
            return null; // one burst, not a sustained regression
        }
        return String.format(Locale.ROOT,
                "%s is above %s (%s × the %d ms %sbudget): %d of %d %s (%.2f %%) in the last %d min took longer, "
                        + "in %d separate %d s intervals",
                what, millis(limitNanos), plain(s.latencyBudgetMultiplier()), budgetMillis, budgetName, l.flagged(),
                l.total(), samples, 100.0 * l.flagged() / l.total(), minutes(w.windowNanos()), intervals,
                TimeUnit.NANOSECONDS.toSeconds(w.bucketNanos()));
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
            SlidingWindowCounter.Counts b = bulkLatency.counts(t);
            return String.format(Locale.ROOT,
                    "%d of %d calls failed in the last %d min; %d of %d timed calls took longer than %s in the "
                            + "last %d min; %d of %d bulk reads took longer than %s to the first byte",
                    e.flagged(), e.total(), minutes(s.errorWindowNanos()), l.flagged(), l.total(),
                    millis(s.latencyLimitNanos()), minutes(s.latencyWindowNanos()), b.flagged(), b.total(),
                    millis(s.bulkLatencyLimitNanos()));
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
