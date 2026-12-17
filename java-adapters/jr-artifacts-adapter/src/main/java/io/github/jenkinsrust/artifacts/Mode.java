package io.github.jenkinsrust.artifacts;

import io.github.jenkinsrust.common.MigrationLadder;

/**
 * How the adapter uses jr-artifacts once it is enabled: the stage of the migration ladder
 * (docs/10-migration-plan.md §10.3). The order matters: automatic rollback drops one stage
 * ({@link MigrationLadder}). The constant names are saved in the configuration XML and used in
 * JCasC: never rename or reorder them.
 *
 * <p>In every stage the stock archive ({@code builds/<n>/archive/}) is still written first and
 * kept, so dropping a stage, or switching the adapter off, never loses an artifact.
 */
public enum Mode {
    /**
     * Stage 1, shadow. The stock archive is the source of truth and is all users see. After each
     * {@code archive()} call, the archived files are copied to jr-artifacts in the background; when
     * the build is finalized, the copy is compared with the stock archive (paths, sizes, SHA-256).
     */
    SHADOW,
    /**
     * Stage 2, verify. As {@link #SHADOW}; in addition, the first time a verified build's
     * artifacts are looked at, every file is read back from jr-artifacts in the background and
     * compared with the stock file. Users are still served the stock archive.
     */
    VERIFY,
    /**
     * Stage 3, Rust primary with the stock copy kept. Writes as {@link #SHADOW}. For builds whose
     * copy was verified identical, browsing, listing and downloads are served from jr-artifacts,
     * falling back to the stock archive on any error. Timestamps and file modes come from the stock
     * archive (the v1 contract does not carry them).
     */
    PRIMARY;

    /** @return the stage below this one, or null for {@link #SHADOW} */
    Mode lower() {
        return MigrationLadder.lower(this);
    }
}
