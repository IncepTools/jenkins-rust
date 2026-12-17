package io.github.jenkinsrust.fingerprints;

import hudson.model.Fingerprint;
import jenkins.model.FingerprintFacet;

/** A plugin-style persisted facet with its own fields, to check facets round-trip unchanged. */
public class TestFacet extends FingerprintFacet {

    private final String data;
    private final boolean blocksDeletion;

    TestFacet(Fingerprint fingerprint, long timestamp, String data, boolean blocksDeletion) {
        super(fingerprint, timestamp);
        this.data = data;
        this.blocksDeletion = blocksDeletion;
    }

    String getData() {
        return data;
    }

    @Override
    public boolean isFingerprintDeletionBlocked() {
        return blocksDeletion;
    }
}
