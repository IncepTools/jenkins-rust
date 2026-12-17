package io.github.jenkinsrust.logd;

import io.github.jenkinsrust.common.MigrationLadder;

/**
 * How the adapter uses jr-logd once it is enabled: the stage of the migration ladder
 * (docs/10-migration-plan.md §10.3). The order matters: automatic rollback drops one stage
 * ({@link MigrationLadder}). The constant names are saved in the configuration XML and used in
 * JCasC: never rename or reorder them.
 */
public enum Mode {
    /**
     * Stage 1, shadow. Stock file storage stays the source of truth and is all users see. A copy
     * of every byte is sent to jr-logd in the background, and compared at the end of the build.
     */
    SHADOW,
    /**
     * Stage 2, verify. As {@link #SHADOW}; in addition, when a finished, verified build's console
     * is read, the stock log is served and the same range is also read from jr-logd in the
     * background and compared. Writes stay asynchronous (see docs/components/logd.md).
     */
    VERIFY,
    /**
     * Stage 3, Rust primary with the stock copy kept. Writes as {@link #SHADOW}. For finished builds
     * whose copy was verified byte-identical, the plain and raw console text is read from jr-logd,
     * falling back to the stock file on any error. HTML console rendering and per-step logs still
     * come from the stock file (they need the stock step index, which the v1 contract does not
     * carry).
     */
    PRIMARY;

    /** @return the stage below this one, or null for {@link #SHADOW} */
    Mode lower() {
        return MigrationLadder.lower(this);
    }
}
