package io.github.jenkinsrust.common;

import java.util.Arrays;

/**
 * Two counts, all samples and flagged samples (for example calls and failed calls), over a sliding
 * time window. The window is split into a fixed number of buckets, so memory is the same whatever
 * the call rate: three {@code long} arrays of {@code buckets} entries.
 *
 * <p>At time {@code t} the window holds the bucket that contains {@code t} and the
 * {@code buckets - 1} buckets before it. It therefore covers at least
 * {@code (buckets - 1) / buckets} of the window length and never more than the whole length: a
 * sample drops out with its whole bucket, never later than one window after it was recorded.
 *
 * <p>Time is a monotonic count of nanoseconds supplied by the caller (normally
 * {@link System#nanoTime()}). If it goes backwards, the counter keeps using the latest time it has
 * seen, so a sample is never placed in a bucket that was already reused. If it jumps forward by
 * more than the window, every old bucket falls out of the window.
 *
 * <p>Not thread-safe: the owner synchronizes. Never does I/O.
 */
public final class SlidingWindowCounter {

    /** Buckets per window used by {@link ServiceCallMonitor}. */
    public static final int DEFAULT_BUCKETS = 30;

    private static final long EMPTY = Long.MIN_VALUE;

    private final long windowNanos;
    private final long bucketNanos;
    private final int buckets;
    private final long[] epoch;
    private final long[] total;
    private final long[] flagged;
    private long latestBucket = EMPTY;

    /** Totals over the window. */
    public record Counts(long total, long flagged) {}

    /**
     * @param windowNanos the window length in nanoseconds, at least {@code buckets}
     * @param buckets the number of buckets, at least 1
     */
    public SlidingWindowCounter(long windowNanos, int buckets) {
        if (buckets < 1 || windowNanos < buckets) {
            throw new IllegalArgumentException("window " + windowNanos + " ns in " + buckets + " buckets");
        }
        this.windowNanos = windowNanos;
        this.buckets = buckets;
        this.bucketNanos = windowNanos / buckets;
        this.epoch = new long[buckets];
        this.total = new long[buckets];
        this.flagged = new long[buckets];
        Arrays.fill(epoch, EMPTY);
    }

    /** @return the window length in nanoseconds, as given */
    public long windowNanos() {
        return windowNanos;
    }

    /** @return the length of one bucket in nanoseconds */
    public long bucketNanos() {
        return bucketNanos;
    }

    private long bucketOf(long nowNanos) {
        long b = Math.floorDiv(nowNanos, bucketNanos);
        if (latestBucket != EMPTY && b < latestBucket) {
            return latestBucket; // the clock went backwards: keep the latest time seen
        }
        latestBucket = b;
        return b;
    }

    /**
     * Counts one sample.
     *
     * @param nowNanos the current time
     * @param flag whether the sample is flagged (failed, or slower than the limit)
     */
    public void record(long nowNanos, boolean flag) {
        long b = bucketOf(nowNanos);
        int slot = (int) Math.floorMod(b, (long) buckets);
        if (epoch[slot] != b) {
            epoch[slot] = b;
            total[slot] = 0;
            flagged[slot] = 0;
        }
        total[slot]++;
        if (flag) {
            flagged[slot]++;
        }
    }

    /**
     * @param nowNanos the current time
     * @return the totals over the window that ends at {@code nowNanos}
     */
    public Counts counts(long nowNanos) {
        long b = bucketOf(nowNanos);
        long t = 0;
        long f = 0;
        for (int i = 0; i < buckets; i++) {
            long e = epoch[i];
            if (e != EMPTY && e <= b && b - e < buckets) {
                t += total[i];
                f += flagged[i];
            }
        }
        return new Counts(t, f);
    }

    /**
     * How many buckets in the window hold at least one flagged sample. A burst of flagged samples
     * (for example every call in flight during one JVM pause) lands in one or two buckets; a
     * sustained regression flags samples in many.
     *
     * @param nowNanos the current time
     * @return the number of buckets in the window that ends at {@code nowNanos} with a flagged sample
     */
    public int flaggedBuckets(long nowNanos) {
        long b = bucketOf(nowNanos);
        int n = 0;
        for (int i = 0; i < buckets; i++) {
            long e = epoch[i];
            if (e != EMPTY && e <= b && b - e < buckets && flagged[i] > 0) {
                n++;
            }
        }
        return n;
    }

    /** Forgets every sample. The latest time seen is kept. */
    public void clear() {
        Arrays.fill(epoch, EMPTY);
        Arrays.fill(total, 0);
        Arrays.fill(flagged, 0);
    }
}
