package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import java.util.ArrayDeque;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Map;
import java.util.function.BiConsumer;

/**
 * Compares the webhooks jr-events received (events marked {@code observe_only}) with the ones the
 * stock endpoints received ({@link StockWebhookFilter}), by provider and delivery id.
 *
 * <p>Both sides arrive in any order and at slightly different times, so each side waits up to
 * {@link #matchWindowMillis} for the other. A pair is a match; an entry still alone after the
 * window was seen by one side only. Webhooks without a delivery id, or for a provider without a
 * configured endpoint path, can't be compared and are only counted.
 *
 * <p>Stock requests the endpoint refused (status 400 or more) wait apart: they pair with a jr-events
 * entry like any other, but one left alone is not a discrepancy, because anyone can post to a
 * stock endpoint with a made-up delivery id. They have their own bound, so a flood of them never
 * pushes out real entries.
 *
 * <p>Bounded: each side keeps at most {@link #MAX_ENTRIES} waiting entries; the oldest is dropped
 * (and counted as not comparable) when full. Never does I/O. Thread-safe.
 */
final class ObservationLedger {

    /** Waiting entries per side, and remembered sequences. */
    static final int MAX_ENTRIES = 10_000;

    /** How long one side waits for the other, in milliseconds. Tests shorten it. */
    static volatile long matchWindowMillis = 5 * 60 * 1000L;

    private static final ObservationLedger INSTANCE = new ObservationLedger(
            (equal, detail) -> EventsMigrationGuard.get().recordObserved(equal, detail));

    /** Counters since the last reset. */
    record Counts(long matched, long onlyJrEvents, long onlyStock, long uncomparable, long pending) {}

    private final BiConsumer<Boolean, String> sink;
    private final LinkedHashMap<String, Long> stock = new LinkedHashMap<>();
    private final LinkedHashMap<String, Long> jrEvents = new LinkedHashMap<>();
    /** Stock requests the endpoint refused; alone they are dropped silently. */
    private final LinkedHashMap<String, Long> refused = new LinkedHashMap<>();
    private final LinkedHashSet<Long> seenSequences = new LinkedHashSet<>();
    private long matched;
    private long onlyJrEvents;
    private long onlyStock;
    private long uncomparable;
    /** Outcomes found while sweeping, reported by {@link #drain()} after the lock is released. */
    private final ArrayDeque<String> lonely = new ArrayDeque<>();

    /** @param sink told of each comparison outcome: (equal, description if not) */
    ObservationLedger(@NonNull BiConsumer<Boolean, String> sink) {
        this.sink = sink;
    }

    static @NonNull ObservationLedger get() {
        return INSTANCE;
    }

    private static String key(String provider, String deliveryId) {
        return provider + ":" + deliveryId;
    }

    /**
     * A delivery reached a stock endpoint, which accepted it.
     *
     * @param provider provider name
     * @param deliveryId its delivery id header, or empty
     * @param now current time in millis
     */
    void recordStock(@NonNull String provider, @NonNull String deliveryId, long now) {
        recordStock(provider, deliveryId, true, now);
    }

    /**
     * A request reached a stock endpoint.
     *
     * @param provider provider name
     * @param deliveryId its delivery id header, or empty
     * @param accepted whether the endpoint accepted it (a status below 400)
     * @param now current time in millis
     */
    void recordStock(@NonNull String provider, @NonNull String deliveryId, boolean accepted, long now) {
        boolean match = false;
        synchronized (this) {
            sweepLocked(now);
            if (deliveryId.isEmpty()) {
                if (accepted) {
                    uncomparable++;
                }
            } else {
                String k = key(provider, deliveryId);
                match = jrEvents.remove(k) != null;
                if (match) {
                    matched++;
                } else if (accepted) {
                    put(stock, k, now);
                } else {
                    refused.put(k, now);
                    if (refused.size() > MAX_ENTRIES) {
                        Iterator<String> it = refused.keySet().iterator();
                        it.next();
                        it.remove();
                    }
                }
            }
        }
        report(match);
    }

    /**
     * jr-events delivered an {@code observe_only} event.
     *
     * @param sequence its queue sequence; a redelivery of a sequence already seen is ignored
     * @param provider provider name
     * @param deliveryId its delivery id, or empty
     * @param comparable whether the provider has a configured endpoint path (else only counted)
     * @param now current time in millis
     * @return false if the sequence was already counted
     */
    boolean recordJrEvents(long sequence, @NonNull String provider, @NonNull String deliveryId, boolean comparable,
            long now) {
        boolean match = false;
        boolean first;
        synchronized (this) {
            sweepLocked(now);
            first = seenSequences.add(sequence);
            if (first && seenSequences.size() > MAX_ENTRIES) {
                Iterator<Long> it = seenSequences.iterator();
                it.next();
                it.remove();
            }
            if (first) {
                if (deliveryId.isEmpty() || !comparable) {
                    uncomparable++;
                } else {
                    String k = key(provider, deliveryId);
                    match = stock.remove(k) != null || refused.remove(k) != null;
                    if (match) {
                        matched++;
                    } else {
                        put(jrEvents, k, now);
                    }
                }
            }
        }
        report(match);
        return first;
    }

    /**
     * Settles entries older than the window as seen by one side only.
     *
     * @param now current time in millis
     */
    void sweep(long now) {
        synchronized (this) {
            sweepLocked(now);
        }
        report(false);
    }

    /** Reports a match, then the lonely entries found by sweeps; never under this object's lock. */
    private void report(boolean match) {
        if (match) {
            sink.accept(true, "");
        }
        drain();
    }

    private void sweepLocked(long now) {
        long limit = now - matchWindowMillis;
        expire(jrEvents, limit, "received by jr-events but not by the stock endpoint within the window", true);
        expire(stock, limit, "received by the stock endpoint but not by jr-events within the window", false);
        for (Iterator<Long> it = refused.values().iterator(); it.hasNext() && it.next() <= limit;) {
            it.remove();
        }
    }

    /** Reports the outcomes collected by sweeps; called without holding this object's lock. */
    private void drain() {
        while (true) {
            String detail;
            synchronized (this) {
                detail = lonely.poll();
            }
            if (detail == null) {
                return;
            }
            sink.accept(false, detail);
        }
    }

    private void expire(LinkedHashMap<String, Long> side, long limit, String what, boolean jr) {
        for (Iterator<Map.Entry<String, Long>> it = side.entrySet().iterator(); it.hasNext();) {
            Map.Entry<String, Long> e = it.next();
            if (e.getValue() > limit) {
                break; // insertion order is arrival order
            }
            it.remove();
            if (jr) {
                onlyJrEvents++;
            } else {
                onlyStock++;
            }
            if (lonely.size() < 100) {
                lonely.add("webhook " + e.getKey() + " " + what);
            }
        }
    }

    private void put(LinkedHashMap<String, Long> side, String k, long now) {
        side.put(k, now);
        if (side.size() > MAX_ENTRIES) {
            Iterator<String> it = side.keySet().iterator();
            it.next();
            it.remove();
            uncomparable++;
        }
    }

    /** @return the counters */
    synchronized @NonNull Counts counts() {
        return new Counts(matched, onlyJrEvents, onlyStock, uncomparable, stock.size() + jrEvents.size());
    }

    /** Clears everything (administrator reset, tests). */
    synchronized void reset() {
        stock.clear();
        jrEvents.clear();
        refused.clear();
        seenSequences.clear();
        lonely.clear();
        matched = 0;
        onlyJrEvents = 0;
        onlyStock = 0;
        uncomparable = 0;
    }
}
