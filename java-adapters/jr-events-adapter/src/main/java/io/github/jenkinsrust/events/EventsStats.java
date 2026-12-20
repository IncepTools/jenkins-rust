package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Counters since Jenkins started (or since the last reset), for the configuration page, the
 * administrative monitor and tests. Never does I/O. Bounded: the set of held sequences keeps at
 * most {@link #MAX_HELD} entries.
 */
final class EventsStats {

    static final int MAX_HELD = 10_000;
    private static final EventsStats INSTANCE = new EventsStats();

    final AtomicLong received = new AtomicLong();
    final AtomicLong observed = new AtomicLong();
    final AtomicLong acked = new AtomicLong();
    final AtomicLong forwarded = new AtomicLong();
    final AtomicLong rejected = new AtomicLong();
    final AtomicLong forwardFailures = new AtomicLong();
    final AtomicLong nativeFired = new AtomicLong();
    final AtomicLong nativeFailures = new AtomicLong();
    final AtomicLong nativeFallbacks = new AtomicLong();
    private volatile String nativeFallbackReason;
    final AtomicLong stockArrivals = new AtomicLong();
    /** Requests to a configured stock path that the endpoint refused (status 400 or more). */
    final AtomicLong stockRefused = new AtomicLong();
    final AtomicLong stockArrivalsWhileDelivering = new AtomicLong();
    final AtomicLong forwardedArrivals = new AtomicLong();
    final AtomicLong subscriptions = new AtomicLong();
    private volatile String lastError;

    /** Sequences received and deliberately not acknowledged, oldest first. */
    private final LinkedHashMap<Long, String> held = new LinkedHashMap<>(); // guarded by itself

    private EventsStats() {}

    static @NonNull EventsStats get() {
        return INSTANCE;
    }

    void hold(long sequence, @NonNull String why) {
        synchronized (held) {
            held.put(sequence, why);
            if (held.size() > MAX_HELD) {
                Iterator<Long> it = held.keySet().iterator();
                it.next();
                it.remove();
            }
        }
    }

    void release(long sequence) {
        synchronized (held) {
            held.remove(sequence);
        }
    }

    /** @return events received and held unacknowledged (at most {@link #MAX_HELD}) */
    int heldCount() {
        synchronized (held) {
            return held.size();
        }
    }

    /** @return why the newest held event is held, or null */
    @CheckForNull
    String heldReason() {
        synchronized (held) {
            String last = null;
            for (String why : held.values()) {
                last = why;
            }
            return last;
        }
    }

    void nativeFallbackReason(@CheckForNull String why) {
        nativeFallbackReason = why;
    }

    void error(@CheckForNull String e) {
        lastError = e;
    }

    @CheckForNull
    String lastError() {
        return lastError;
    }

    @NonNull
    String describe() {
        ObservationLedger.Counts c = ObservationLedger.get().counts();
        return String.format(Locale.ROOT,
                "%d received, %d acknowledged, %d observed (%d matched, %d only in jr-events, %d only at the stock "
                        + "endpoint, %d not comparable, %d waiting), %d forwarded, %d rejected by the endpoint, "
                        + "%d forward failures, %d held; native: %d fired, %d failed, %d forwarded instead%s; "
                        + "stock endpoint deliveries %d (%d more refused by it); subscriptions %d%s",
                received.get(), acked.get(), observed.get(), c.matched(), c.onlyJrEvents(), c.onlyStock(),
                c.uncomparable(), c.pending(), forwarded.get(), rejected.get(), forwardFailures.get(),
                heldCount(), nativeFired.get(), nativeFailures.get(), nativeFallbacks.get(),
                nativeFallbackReason == null ? "" : " (last: " + nativeFallbackReason + ")",
                stockArrivals.get(), stockRefused.get(), subscriptions.get(),
                lastError == null ? "" : "; last problem: " + lastError);
    }

    /** Clears every counter (after an administrator reviewed a problem, and in tests). */
    void reset() {
        for (AtomicLong a : new AtomicLong[] {received, observed, acked, forwarded, rejected, forwardFailures,
                nativeFired, nativeFailures, nativeFallbacks, stockArrivals, stockRefused, stockArrivalsWhileDelivering,
                forwardedArrivals, subscriptions}) {
            a.set(0);
        }
        synchronized (held) {
            held.clear();
        }
        lastError = null;
        nativeFallbackReason = null;
    }
}
