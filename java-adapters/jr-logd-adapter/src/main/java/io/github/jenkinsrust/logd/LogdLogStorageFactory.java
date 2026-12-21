package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.model.Queue;
import hudson.model.Run;
import hudson.util.DaemonThreadFactory;
import hudson.util.NamingThreadFactory;
import io.github.jenkinsrust.common.Traceparent;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import java.io.File;
import java.io.IOException;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.logging.Level;
import java.util.logging.Logger;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorageFactory;

/**
 * Chooses the log storage of a Pipeline build (JEP-210).
 *
 * <p>Returns {@code null}, which makes workflow-api use its stock {@code FileLogStorage}, when the
 * adapter is off, when jr-logd was not reachable at the last health probe, when the build resumed
 * after a restart with a non-empty log, while an earlier build of the same name (of a deleted job)
 * is still being copied, or when another {@link LogStorageFactory} is installed
 * (unless an {@link InertLogStorageFactory} says it is inert, see {@link OpenTelemetryIntegration}).
 *
 * <p>{@code LogStorage.of} calls this for every listener and every log read, and does not remember
 * the result (see its javadoc). So the choice for a running build is made once, on the first call,
 * and remembered here until the build is finalized. This method never does network I/O.
 */
@Extension
public class LogdLogStorageFactory implements LogStorageFactory {

    private static final Logger LOGGER = Logger.getLogger(LogdLogStorageFactory.class.getName());

    /** Upper bound of builds copied at the same time; more builds use stock storage only. */
    static int maxSessions = Integer.getInteger(LogdLogStorageFactory.class.getName() + ".maxSessions", 256);

    private static final ExecutorService WORKERS = Executors.newCachedThreadPool(
            new NamingThreadFactory(new DaemonThreadFactory(), "jr-logd shadow"));

    /** Per running build: its session, or {@link #STOCK}. */
    private final Map<String, Object> decisions = new ConcurrentHashMap<>();
    private final Map<String, ShadowSession> active = new ConcurrentHashMap<>();
    private static final Object STOCK = new Object();
    private volatile boolean warnedOtherFactory;

    /** @return the singleton */
    static LogdLogStorageFactory get() {
        return ExtensionList.lookupSingleton(LogdLogStorageFactory.class);
    }

    @CheckForNull
    @Override
    public LogStorage forBuild(@NonNull FlowExecutionOwner owner) {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        if (!cfg.isActive()) {
            return null;
        }
        if (otherActiveFactory()) {
            if (!warnedOtherFactory) {
                warnedOtherFactory = true;
                LOGGER.warning("Another active Pipeline LogStorageFactory is installed; jr-logd adapter stays inactive");
            }
            return null;
        }
        Run<?, ?> run;
        File dir;
        try {
            Queue.Executable exec = owner.getExecutable();
            if (!(exec instanceof Run<?, ?> r)) {
                return null;
            }
            run = r;
            dir = owner.getRootDir();
        } catch (IOException e) {
            return null;
        }
        String id = run.getExternalizableId();
        File log = new File(dir, "log");
        BuildRef ref = BuildRef.newBuilder().setJob(run.getParent().getFullName()).setNumber(run.getNumber()).build();
        Object d = decisions.get(id);
        if (d == null && run.isLogUpdated()) {
            d = decisions.computeIfAbsent(id, k -> decide(k, run, ref, dir, log, cfg.getEffectiveMode()));
        }
        boolean running = run.isLogUpdated();
        if (d instanceof ShadowSession s && running) {
            return new TeeLogStorage(log, s);
        }
        Mode mode = cfg.getEffectiveMode();
        // A finished build reads like any other finished build, even before onFinalized
        // forgets its session.
        if (!running && mode != Mode.SHADOW) {
            VerifiedMarker marker = VerifiedMarker.read(dir);
            if (marker != null) {
                return mode == Mode.PRIMARY
                        ? new PrimaryReadStorage(log, ref, marker, LogdConnection.get())
                        : new VerifyingReadStorage(log, ref, marker, LogdConnection.get());
            }
        }
        return null;
    }

    /**
     * Whether another log storage factory may claim builds. A factory judged inert by an
     * {@link InertLogStorageFactory} (for example the OpenTelemetry plugin's while its log export
     * is off) does not count.
     */
    private boolean otherActiveFactory() {
        ExtensionList<InertLogStorageFactory> judges = ExtensionList.lookup(InertLogStorageFactory.class);
        for (LogStorageFactory f : ExtensionList.lookup(LogStorageFactory.class)) {
            if (f == this || judges.stream().anyMatch(j -> j.isInert(f))) {
                continue;
            }
            return true;
        }
        return false;
    }

    /** Runs once per running build, without network I/O. */
    private Object decide(String id, Run<?, ?> run, BuildRef ref, File dir, File log, Mode mode) {
        if (!LogdConnection.get().isUpForDecision()) {
            ShadowStats.get().stockFallbacks.incrementAndGet();
            LOGGER.log(Level.INFO, "jr-logd not up at start of {0} ({1}): using stock log storage only",
                    new Object[] {id, LogdConnection.get().describeHealth()});
            return STOCK;
        }
        if (log.length() > 0) {
            LOGGER.log(Level.FINE, "{0} resumed with an existing log: not copied to jr-logd", id);
            return STOCK;
        }
        if (active.containsKey(id)) {
            // A session of the same name still runs: the build of a deleted job whose name was
            // used again. It owns the log in jr-logd; this build is not copied.
            LOGGER.log(Level.INFO, "{0}: a copy of an earlier build of the same name is still running; using stock only", id);
            return STOCK;
        }
        if (active.size() >= maxSessions) {
            LOGGER.log(Level.FINE, "{0}: {1} builds already copied; using stock only", new Object[] {id, maxSessions});
            return STOCK;
        }
        ShadowSession s = new ShadowSession(id, ref, dir, mode, LogdConnection.get(), () -> active.remove(id),
                Traceparent.forRun(run));
        active.put(id, s);
        ShadowStats.get().started.incrementAndGet();
        WORKERS.submit(s);
        return s;
    }

    /** Forgets the choice for a build that is finished. */
    void forget(@NonNull Run<?, ?> run) {
        decisions.remove(run.getExternalizableId());
    }

    /** @return the number of builds being copied right now */
    int activeSessions() {
        return active.size();
    }
}
