package io.github.jenkinsrust.artifacts;

import java.util.concurrent.atomic.AtomicLong;

/**
 * Counters since Jenkins started. Shown on the configuration page. The §10.3 exit gates
 * ("0 lost records", "0 mismatches over 10,000 compared reads") are read from these.
 */
public final class ArtifactsStats {

    private static final ArtifactsStats INSTANCE = new ArtifactsStats();

    final AtomicLong managed = new AtomicLong();
    final AtomicLong stockFallbacks = new AtomicLong();
    final AtomicLong filesCopied = new AtomicLong();
    final AtomicLong bytesCopied = new AtomicLong();
    final AtomicLong matched = new AtomicLong();
    final AtomicLong mismatched = new AtomicLong();
    final AtomicLong incomplete = new AtomicLong();
    final AtomicLong comparedReads = new AtomicLong();
    final AtomicLong readMismatches = new AtomicLong();
    final AtomicLong comparesSkipped = new AtomicLong();
    final AtomicLong primaryReads = new AtomicLong();
    final AtomicLong readFallbacks = new AtomicLong();
    final AtomicLong deleteFailures = new AtomicLong();

    private ArtifactsStats() {}

    /** @return the process-wide counters */
    public static ArtifactsStats get() {
        return INSTANCE;
    }

    /** @return builds that got the adapter's artifact manager */
    public long getManaged() {
        return managed.get();
    }

    /**
     * @return archive steps that got the stock manager only because jr-artifacts was not up. Core
     *     asks again at each archive step of a build no factory claimed, so such a build counts once
     *     per step.
     */
    public long getStockFallbacks() {
        return stockFallbacks.get();
    }

    /** @return files copied to jr-artifacts */
    public long getFilesCopied() {
        return filesCopied.get();
    }

    /** @return bytes copied to jr-artifacts */
    public long getBytesCopied() {
        return bytesCopied.get();
    }

    /** @return builds whose copy matched the stock archive when the build was finalized */
    public long getMatched() {
        return matched.get();
    }

    /** @return builds whose copy differed from the stock archive */
    public long getMismatched() {
        return mismatched.get();
    }

    /** @return builds whose copy was abandoned (service error, limit, queue full); not compared */
    public long getIncomplete() {
        return incomplete.get();
    }

    /** @return stage 2 files read back from jr-artifacts and compared with the stock file */
    public long getComparedReads() {
        return comparedReads.get();
    }

    /** @return stage 2 compared reads that differed */
    public long getReadMismatches() {
        return readMismatches.get();
    }

    /** @return stage 2 comparisons not done because the queue was full */
    public long getComparesSkipped() {
        return comparesSkipped.get();
    }

    /** @return stage 3 files served from jr-artifacts */
    public long getPrimaryReads() {
        return primaryReads.get();
    }

    /** @return stage 3 operations that fell back to the stock archive after a jr-artifacts error */
    public long getReadFallbacks() {
        return readFallbacks.get();
    }

    /** @return builds whose copy in jr-artifacts could not be deleted */
    public long getDeleteFailures() {
        return deleteFailures.get();
    }

    @Override
    public String toString() {
        return "managed=" + managed + " stockFallbacks=" + stockFallbacks + " filesCopied=" + filesCopied
                + " bytesCopied=" + bytesCopied + " matched=" + matched + " mismatched=" + mismatched
                + " incomplete=" + incomplete + " comparedReads=" + comparedReads
                + " readMismatches=" + readMismatches + " comparesSkipped=" + comparesSkipped
                + " primaryReads=" + primaryReads + " readFallbacks=" + readFallbacks
                + " deleteFailures=" + deleteFailures;
    }
}
