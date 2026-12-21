package io.github.jenkinsrust.common;

import hudson.ExtensionList;
import hudson.init.InitMilestone;
import hudson.init.Initializer;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Probes every active adapter's service once while Jenkins starts, so the first builds and the
 * first fingerprint sync see an answer (UP, DOWN or INCOMPATIBLE) instead of
 * {@link ServiceHealth#UNKNOWN}.
 *
 * <p>Without it the first probe is the periodic {@link ServiceHealthProbe}, whose first run core
 * schedules at a random delay of up to one period (30 seconds; {@code PeriodicWork.getInitialDelay}).
 * Every build that started before it was treated as if the service were down, and used stock for
 * its whole life.
 *
 * <p>It runs after the system configuration is loaded and adapted (so a JCasC file has been
 * applied) and before initialization completes. Builds cannot start earlier: core creates the
 * executors only after the reactor finished ({@code Jenkins} constructor, {@code updateComputerList}).
 * The probes of all adapters run in parallel on Jenkins timer threads; this initializer waits for
 * them for at most the largest configured deadline among the active adapters (default 5 seconds).
 * The wait is that long only if a service does not answer at all: a refused connection or an
 * answer ends it at once. After the wait it returns; a probe still running finishes in the
 * background. No Jenkins lock is held, and an adapter that is off is not probed.
 */
public final class StartupHealthProbe {

    private static final Logger LOGGER = Logger.getLogger(StartupHealthProbe.class.getName());

    private StartupHealthProbe() {}

    /** Runs once while Jenkins starts. */
    @Initializer(after = InitMilestone.SYSTEM_CONFIG_ADAPTED, before = InitMilestone.COMPLETED)
    public static void probeAll() {
        probe(ExtensionList.lookup(ServiceConnection.class));
    }

    /**
     * Probes the active connections in parallel and waits for them together.
     *
     * @param connections the adapters' connections
     */
    static void probe(List<? extends ServiceConnection> connections) {
        List<ServiceConnection> active = new ArrayList<>();
        long boundMillis = 0;
        for (ServiceConnection c : connections) {
            AbstractServiceConfiguration cfg = c.configuration();
            if (cfg.isActive()) {
                active.add(c);
                boundMillis = Math.max(boundMillis, TimeUnit.SECONDS.toMillis(cfg.getDeadlineSeconds()));
            }
        }
        if (active.isEmpty()) {
            return;
        }
        for (ServiceConnection c : active) {
            if (!c.isHealthKnown()) {
                c.probeShared();
            }
        }
        long end = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(boundMillis);
        for (ServiceConnection c : active) {
            long left = Math.max(0, TimeUnit.NANOSECONDS.toMillis(end - System.nanoTime()));
            c.awaitHealth(left);
            LOGGER.log(Level.INFO, "{0} at startup: {1}", new Object[] {c.serviceName(), c.describeHealth()});
        }
    }
}
