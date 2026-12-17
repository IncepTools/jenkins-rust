package io.github.jenkinsrust.fingerprints;

import io.github.jenkinsrust.common.MigrationLadder;

/**
 * How the adapter uses jr-fingerprints once it is enabled: the stage of the migration ladder
 * (docs/10-migration-plan.md §10.3). The order matters: automatic rollback drops one stage
 * ({@link MigrationLadder}). The constant names are saved in the configuration XML and used in
 * JCasC: never rename or reorder them.
 */
public enum Mode {
    /**
     * Stage 1, shadow. The stock file storage stays configured, the source of truth and all users
     * see. Every fingerprint the stock storage saves is copied to jr-fingerprints in the background
     * and read back to check the copy. The sync job copies fingerprints saved before the adapter
     * was on and removes copies whose stock file is gone.
     */
    SHADOW,
    /**
     * Stage 2, verify. As {@link #SHADOW}; in addition, each sync run compares every stock
     * fingerprint with the jr-fingerprints copy, and a difference counts as a mismatch for the
     * rollback rule.
     */
    VERIFY,
    /**
     * Stage 3, Rust primary. Takes effect only when an administrator also selects
     * {@link JrFingerprintStorage} as the fingerprint storage (core's <b>Fingerprints</b> section,
     * JCasC {@code fingerprints: storage: jrFingerprintStorage}). Until then it behaves as
     * {@link #VERIFY}. Once selected, jr-fingerprints is authoritative; fingerprints still in stock
     * files are moved into it by core when loaded, and served from the stock file while
     * jr-fingerprints is unreachable.
     */
    PRIMARY;

    /** @return the stage below this one, or null for {@link #SHADOW} */
    Mode lower() {
        return MigrationLadder.lower(this);
    }
}
