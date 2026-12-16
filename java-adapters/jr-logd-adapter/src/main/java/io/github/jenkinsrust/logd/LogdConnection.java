package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.init.TermMilestone;
import hudson.init.Terminator;
import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
import io.github.jenkinsrust.proto.logd.v1.LogServiceGrpc;
import io.grpc.ChannelCredentials;
import io.grpc.Grpc;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.grpc.health.v1.HealthCheckRequest;
import io.grpc.health.v1.HealthCheckResponse;
import io.grpc.health.v1.HealthGrpc;
import java.util.Objects;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.util.Timer;

/**
 * The gRPC channel to jr-logd and its last known health.
 *
 * <p>Health is probed in the background ({@link LogdHealthProbe}, after a configuration change,
 * and on demand from the "Test connection" button). {@link LogdLogStorageFactory} only reads the
 * cached result, so deciding a build's storage never does network I/O, and never does it while a
 * Jenkins lock may be held (docs/03-architecture.md §3.7).
 *
 * <p>Every stub handed out carries a deadline.
 */
@Extension
public class LogdConnection {

    private static final Logger LOGGER = Logger.getLogger(LogdConnection.class.getName());

    /**
     * jr-logd answers Read with up to 4 MiB of data plus framing, above grpc-java's 4 MiB default.
     */
    static final int MAX_INBOUND_MESSAGE_BYTES = 8 * 1024 * 1024;

    /** What a channel factory needs: the target and how to secure it. */
    record Target(@NonNull String address, @NonNull ChannelCredentials credentials) {}

    /** The production channel factory. */
    static final Function<Target, ManagedChannel> DEFAULT_CHANNEL_FACTORY = LogdConnection::defaultChannel;

    /** Builds channels. Tests replace it with an in-process channel factory. */
    static volatile Function<Target, ManagedChannel> channelFactory = DEFAULT_CHANNEL_FACTORY;

    /** Health as last observed. INCOMPATIBLE: reachable, but fails the minimum-version check. */
    enum Health { UNKNOWN, UP, DOWN, INCOMPATIBLE }

    private final Object lock = new Object();
    private ManagedChannel channel;
    private LogdChannels.Settings channelSettings;
    private String channelFingerprint;

    private volatile Health health = Health.UNKNOWN;
    private volatile String healthDetail = "not checked yet";
    private volatile String healthAddress = "";

    /** @return the singleton */
    public static @NonNull LogdConnection get() {
        return ExtensionList.lookupSingleton(LogdConnection.class);
    }

    private static ManagedChannel defaultChannel(Target t) {
        return Grpc.newChannelBuilder(t.address(), t.credentials())
                .maxInboundMessageSize(MAX_INBOUND_MESSAGE_BYTES)
                .build();
    }

    /**
     * Returns the channel for these settings, replacing the previous one if they changed.
     * Creating a channel does not connect; it does no network I/O. It may read the credential
     * store, and is never called while a Jenkins lock is held.
     *
     * @throws StatusRuntimeException {@code FAILED_PRECONDITION} if the TLS settings can't be used
     */
    @NonNull
    ManagedChannel channel(@NonNull LogdChannels.Settings settings) {
        synchronized (lock) {
            if (channel != null && settings.equals(channelSettings)) {
                return channel;
            }
        }
        return install(settings, LogdChannels.resolve(settings));
    }

    private ManagedChannel install(LogdChannels.Settings settings, LogdChannels.Material m) {
        ManagedChannel old;
        ManagedChannel result;
        synchronized (lock) {
            if (channel != null && settings.equals(channelSettings) && m.fingerprint().equals(channelFingerprint)) {
                return channel;
            }
            old = channel;
            channel = channelFactory.apply(new Target(settings.address(), m.credentials()));
            channelSettings = settings;
            channelFingerprint = m.fingerprint();
            result = channel;
        }
        if (old != null) {
            old.shutdown();
        }
        return result;
    }

    /** @return the channel for the configured settings */
    @NonNull
    ManagedChannel channel() {
        return channel(LogdChannels.Settings.of(JrLogdConfiguration.get()));
    }

    /** @return a blocking stub with the configured deadline; create one per call */
    @NonNull
    LogServiceGrpc.LogServiceBlockingStub blocking() {
        return blocking(null);
    }

    /**
     * @param traceparent W3C trace context to send, or null
     * @return a blocking stub with the configured deadline; create one per call
     */
    @NonNull
    LogServiceGrpc.LogServiceBlockingStub blocking(@CheckForNull String traceparent) {
        LogServiceGrpc.LogServiceBlockingStub stub = LogServiceGrpc.newBlockingStub(channel())
                .withInterceptors(Traceparent.INTERCEPTOR);
        // CallOptions rejects null values: set the option only when there is one.
        return (traceparent == null ? stub : stub.withOption(Traceparent.OPTION, traceparent))
                .withDeadlineAfter(JrLogdConfiguration.get().getDeadlineSeconds(), TimeUnit.SECONDS);
    }

    /** @return an async stub with the configured deadline; create one per call */
    @NonNull
    LogServiceGrpc.LogServiceStub async() {
        return async(null);
    }

    /**
     * @param traceparent W3C trace context to send, or null
     * @return an async stub with the configured deadline; create one per call
     */
    @NonNull
    LogServiceGrpc.LogServiceStub async(@CheckForNull String traceparent) {
        LogServiceGrpc.LogServiceStub stub = LogServiceGrpc.newStub(channel())
                .withInterceptors(Traceparent.INTERCEPTOR);
        return (traceparent == null ? stub : stub.withOption(Traceparent.OPTION, traceparent))
                .withDeadlineAfter(JrLogdConfiguration.get().getDeadlineSeconds(), TimeUnit.SECONDS);
    }

    /**
     * True if the last probe of the configured address succeeded. Never does network I/O.
     *
     * @return whether jr-logd was reachable at the last probe
     */
    boolean isUp() {
        return health == Health.UP && healthAddress.equals(JrLogdConfiguration.get().getAddress());
    }

    /** @return a one-line description of the last probe */
    @NonNull
    String describeHealth() {
        return health + (healthAddress.isEmpty() ? "" : " (" + healthAddress + ")") + ": " + healthDetail;
    }

    /** Probes the configured address on a Jenkins timer thread. */
    void probeAsync() {
        Timer.get().execute(this::probe);
    }

    /**
     * Probes the configured address now and records the result. Call off any Jenkins lock.
     * Also rebuilds the channel when the client certificate behind the same credential ID changed
     * (rotation), so a renewed certificate is used within one probe interval.
     */
    void probe() {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        if (!cfg.isActive()) {
            record(Health.UNKNOWN, "", "adapter disabled");
            return;
        }
        LogdChannels.Settings s = LogdChannels.Settings.of(cfg);
        String problem;
        try {
            ManagedChannel ch = install(s, LogdChannels.resolve(s));
            problem = probe(ch, cfg.getDeadlineSeconds(), s.tls());
        } catch (StatusRuntimeException e) {
            problem = LogdChannels.describe(e, s.tls());
        }
        Health h = problem == null ? Health.UP
                : problem.startsWith(INCOMPATIBLE) ? Health.INCOMPATIBLE : Health.DOWN;
        record(h, s.address(), problem == null ? "reachable and compatible (" + s.describe() + ")" : problem);
    }

    /**
     * One probe without changing the recorded health or the shared channel (for "Test connection").
     *
     * @return null if reachable, otherwise the problem
     */
    @CheckForNull
    String probeOnce(@NonNull LogdChannels.Settings s, int deadlineSeconds) {
        ManagedChannel ch;
        try {
            ch = channelFactory.apply(new Target(s.address(), LogdChannels.resolve(s).credentials()));
        } catch (StatusRuntimeException e) {
            return LogdChannels.describe(e, s.tls());
        }
        try {
            return probe(ch, deadlineSeconds, s.tls());
        } finally {
            ch.shutdownNow();
        }
    }

    /** The API package this adapter speaks; jr-logd must list it in GetInfo. */
    static final String REQUIRED_API = "jr.logd.v1";
    /** The name jr-logd reports in the standard health service. */
    static final String HEALTH_SERVICE = "jr.logd.v1.LogService";
    /** Prefix of problems that mean "reachable but not compatible": shown as such in the UI. */
    static final String INCOMPATIBLE = "jr-logd is not compatible with this adapter: ";

    /**
     * Two calls, each with the deadline: the standard {@code grpc.health.v1.Health/Check} for
     * {@link #HEALTH_SERVICE} must answer {@code SERVING}, and {@code jr.common.v1.InfoService/GetInfo}
     * must list {@link #REQUIRED_API} (the minimum-version check, docs/03-architecture.md §3.4).
     *
     * @return null if usable, otherwise the problem
     */
    @CheckForNull
    private static String probe(ManagedChannel ch, int deadlineSeconds, boolean tls) {
        try {
            HealthCheckResponse h = HealthGrpc.newBlockingStub(ch)
                    .withDeadlineAfter(deadlineSeconds, TimeUnit.SECONDS)
                    .check(HealthCheckRequest.newBuilder().setService(HEALTH_SERVICE).build());
            if (h.getStatus() != HealthCheckResponse.ServingStatus.SERVING) {
                return "jr-logd is not serving: health status " + h.getStatus();
            }
        } catch (StatusRuntimeException e) {
            Status.Code code = e.getStatus().getCode();
            if (code == Status.Code.UNIMPLEMENTED || code == Status.Code.NOT_FOUND) {
                return INCOMPATIBLE + "it does not report " + HEALTH_SERVICE
                        + " in grpc.health.v1 (too old, or not jr-logd)";
            }
            return LogdChannels.describe(e, tls);
        } catch (RuntimeException e) {
            return "jr-logd not reachable: " + e;
        }
        try {
            GetInfoResponse info = InfoServiceGrpc.newBlockingStub(ch)
                    .withDeadlineAfter(deadlineSeconds, TimeUnit.SECONDS)
                    .getInfo(GetInfoRequest.getDefaultInstance());
            if (!info.getApiPackagesList().contains(REQUIRED_API)) {
                return INCOMPATIBLE + info.getService() + " " + info.getVersion() + " supports "
                        + info.getApiPackagesList() + ", but the adapter needs " + REQUIRED_API;
            }
            return null;
        } catch (StatusRuntimeException e) {
            if (e.getStatus().getCode() == Status.Code.UNIMPLEMENTED) {
                return INCOMPATIBLE + "it has no jr.common.v1.InfoService (too old)";
            }
            return LogdChannels.describe(e, tls);
        } catch (RuntimeException e) {
            return "jr-logd not reachable: " + e;
        }
    }

    private void record(Health h, String address, String detail) {
        Health before = health;
        health = h;
        healthAddress = address;
        healthDetail = detail;
        if (before != h) {
            Level level = h == Health.DOWN || h == Health.INCOMPATIBLE ? Level.WARNING : Level.INFO;
            LOGGER.log(level, "jr-logd health {0} -> {1} ({2}): {3}; new Pipeline builds use {4}",
                    new Object[] {before, h, address, detail, h == Health.UP ? "the adapter" : "stock log storage"});
        }
    }

    /** Shuts the channel down when Jenkins stops. */
    @Terminator(after = TermMilestone.COMPLETED)
    public static void shutdown() {
        LogdConnection c = ExtensionList.lookup(LogdConnection.class).get(LogdConnection.class);
        if (c != null) {
            c.close();
        }
    }

    void close() {
        ManagedChannel old;
        synchronized (lock) {
            old = channel;
            channel = null;
            channelSettings = null;
            channelFingerprint = null;
        }
        if (old != null) {
            old.shutdown();
        }
    }
}
