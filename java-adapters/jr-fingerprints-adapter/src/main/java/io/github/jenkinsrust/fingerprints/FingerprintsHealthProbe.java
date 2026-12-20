package io.github.jenkinsrust.fingerprints;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealthProbe;

/** Probes jr-fingerprints every 30 seconds while the adapter is on. */
@Extension
public class FingerprintsHealthProbe extends ServiceHealthProbe {

    /** Creates the periodic work. */
    public FingerprintsHealthProbe() {
        super("jr-fingerprints health probe");
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return FingerprintsConnection.get();
    }

    @Override
    protected void checkRollbackTriggers() {
        MigrationGuard.get().checkServiceTriggers();
    }
}
