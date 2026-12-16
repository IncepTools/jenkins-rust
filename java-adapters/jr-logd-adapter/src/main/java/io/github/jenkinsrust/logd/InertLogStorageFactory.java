package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionPoint;
import org.jenkinsci.plugins.workflow.log.LogStorageFactory;

/**
 * Tells the adapter that another installed {@link LogStorageFactory} is currently inert (it
 * returns {@code null} for every build), so the adapter need not stand aside for it.
 *
 * <p>Without such a judgement the adapter stays inactive whenever another factory is installed.
 */
interface InertLogStorageFactory extends ExtensionPoint {

    /**
     * Must be cheap and do no I/O: it is asked on every {@code forBuild} call.
     *
     * @param other another installed factory
     * @return true if {@code other} returns null for every build right now
     */
    boolean isInert(@NonNull LogStorageFactory other);
}
