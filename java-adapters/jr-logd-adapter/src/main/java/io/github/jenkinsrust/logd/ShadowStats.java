package io.github.jenkinsrust.logd;

import java.util.concurrent.atomic.AtomicLong;

/**
 * Counters of the shadow stage since Jenkins started. Shown on the configuration page and logged
 * by {@link ShadowSession}. The §10.3 exit gate ("0 lost records") is read from these.
 */
public final class ShadowStats {

    private static final ShadowStats INSTANCE = new ShadowStats();

    final AtomicLong started = new AtomicLong();
    final AtomicLong matched = new AtomicLong();
    final AtomicLong mismatched = new AtomicLong();
    final AtomicLong incomplete = new AtomicLong();
    final AtomicLong droppedBytes = new AtomicLong();
    final AtomicLong stockFallbacks = new AtomicLong();
    final AtomicLong readFallbacks = new AtomicLong();
    final AtomicLong spilledBytes = new AtomicLong();
    final AtomicLong replayedBytes = new AtomicLong();
    final AtomicLong comparedReads = new AtomicLong();
    final AtomicLong readMismatches = new AtomicLong();
    final AtomicLong staleDeleted = new AtomicLong();

    private ShadowStats() {}

    /** @return the process-wide counters */
    public static ShadowStats get() {
        return INSTANCE;
    }

    /** @return builds whose log was copied to jr-logd */
    public long getStarted() {
        return started.get();
    }

    /** @return builds whose copy was byte-identical (length and SHA-256) at build end */
    public long getMatched() {
        return matched.get();
    }

    /** @return builds whose copy differed from the stock log at build end */
    public long getMismatched() {
        return mismatched.get();
    }

    /** @return builds whose copy was abandoned (spill limit, service gone too long); not compared */
    public long getIncomplete() {
        return incomplete.get();
    }

    /** @return bytes not copied because a copy was abandoned */
    public long getDroppedBytes() {
        return droppedBytes.get();
    }

    /** @return builds that used stock storage only because jr-logd was not reachable at start */
    public long getStockFallbacks() {
        return stockFallbacks.get();
    }

    /** @return PRIMARY-mode reads that fell back to the stock file after a jr-logd error */
    public long getReadFallbacks() {
        return readFallbacks.get();
    }

    /** @return bytes written to a local spill file while jr-logd was unavailable */
    public long getSpilledBytes() {
        return spilledBytes.get();
    }

    /** @return spilled bytes later sent to jr-logd */
    public long getReplayedBytes() {
        return replayedBytes.get();
    }

    /** @return stage 2 reads that were also read from jr-logd and compared */
    public long getComparedReads() {
        return comparedReads.get();
    }

    /** @return stage 2 compared reads that differed */
    public long getReadMismatches() {
        return readMismatches.get();
    }

    /** @return stale logs deleted before a new build of the same name was copied */
    public long getStaleDeleted() {
        return staleDeleted.get();
    }

    @Override
    public String toString() {
        return "started=" + started + " matched=" + matched + " mismatched=" + mismatched
                + " incomplete=" + incomplete + " droppedBytes=" + droppedBytes
                + " stockFallbacks=" + stockFallbacks + " readFallbacks=" + readFallbacks
                + " spilledBytes=" + spilledBytes + " replayedBytes=" + replayedBytes
                + " comparedReads=" + comparedReads + " readMismatches=" + readMismatches
                + " staleDeleted=" + staleDeleted;
    }
}
