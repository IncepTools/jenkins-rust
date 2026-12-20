package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
import io.github.jenkinsrust.shaded.io.grpc.CallOptions;
import io.github.jenkinsrust.shaded.io.grpc.Channel;
import io.github.jenkinsrust.shaded.io.grpc.ClientCall;
import io.github.jenkinsrust.shaded.io.grpc.ClientInterceptor;
import io.github.jenkinsrust.shaded.io.grpc.ForwardingClientCall;
import io.github.jenkinsrust.shaded.io.grpc.ForwardingClientCallListener;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import io.github.jenkinsrust.shaded.io.grpc.Metadata;
import io.github.jenkinsrust.shaded.io.grpc.MethodDescriptor;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckRequest;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthGrpc;
import io.github.jenkinsrust.shaded.io.grpc.stub.AbstractStub;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.util.Timer;

/**
 * The gRPC channel from an adapter to its Jenkins Rust service, and the service's last known
 * health. An adapter subclasses this once, as an {@code @Extension} singleton.
 *
 * <p>Health is probed in the background (a {@link ServiceHealthProbe}, after a configuration
 * change, and on demand from the "Test connection" button). Code that decides something for a
 * build only reads the cached result ({@link #isUp()}), so it never does network I/O, and never
 * does it while a Jenkins lock may be held (docs/03-architecture.md §3.7).
 *
 * <p>Building a channel does no network I/O and is done outside this object's lock; the old
 * channel is shut down outside the lock too. Every stub prepared by {@link #withCallDefaults}
 * carries the configured deadline, and every probe call has one.
 *
 * <p>Every call made through such a stub, and every background probe, is also recorded in a
 * {@link ServiceCallMonitor}: the evidence for the error-rate, p99-latency and version-mismatch
 * rollback triggers ({@link #serviceProblem()}). Recording takes a private lock for a few
 * arithmetic steps and never does I/O.
 */
public abstract class ServiceConnection {

    private final Object lock = new Object();
    private ManagedChannel channel;
    private ChannelSettings channelSettings;
    private String channelFingerprint;

    private volatile ServiceHealth health = ServiceHealth.UNKNOWN;
    private volatile String healthDetail = "not checked yet";
    private volatile String healthAddress = "";

    private final ServiceCallMonitor calls = new ServiceCallMonitor(this::nanoTime);

    /** Records the outcome and duration of each call. */
    private final ClientInterceptor callRecorder = new ClientInterceptor() {
        @Override
        public <Q, R> ClientCall<Q, R> interceptCall(MethodDescriptor<Q, R> method, CallOptions options, Channel next) {
            return new ForwardingClientCall.SimpleForwardingClientCall<Q, R>(next.newCall(method, options)) {
                @Override
                public void start(Listener<R> listener, Metadata headers) {
                    long started = calls.nanoTime();
                    super.start(new ForwardingClientCallListener.SimpleForwardingClientCallListener<R>(listener) {
                        @Override
                        public void onClose(Status status, Metadata trailers) {
                            try {
                                recordCall(method, status, calls.nanoTime() - started);
                            } finally {
                                super.onClose(status, trailers);
                            }
                        }
                    }, headers);
                }
            };
        }
    };

    /** @return the adapter's global configuration */
    protected abstract @NonNull AbstractServiceConfiguration configuration();

    /** @return the service's name in messages, for example {@code jr-logd} */
    protected abstract @NonNull String serviceName();

    /** @return the API package the adapter speaks; the service must list it in GetInfo */
    protected abstract @NonNull String requiredApi();

    /** @return the name the service reports in the standard health service */
    protected abstract @NonNull String healthServiceName();

    /**
     * Builds a channel. Must do no network I/O. Adapters normally call
     * {@link GrpcChannels#newChannel}; tests replace it with an in-process channel.
     *
     * @param target the target and its credentials
     * @return a new channel
     */
    protected abstract @NonNull ManagedChannel newChannel(@NonNull ChannelTarget target);

    /**
     * The clock of the rollback trigger windows, in monotonic nanoseconds. Adapters override it only
     * so tests can move time.
     *
     * @return the current time
     */
    protected long nanoTime() {
        return System.nanoTime();
    }

    /**
     * Whether a call's duration is a p99 latency sample. Default: every unary call. Streams last as
     * long as their data, so they are never samples; an adapter excludes unary calls whose time
     * grows with the amount of data, too.
     *
     * @param method the called method
     * @return whether to time it
     */
    protected boolean isLatencyMeasured(@NonNull MethodDescriptor<?, ?> method) {
        return method.getType() == MethodDescriptor.MethodType.UNARY;
    }

    /**
     * Whether a call's status means the service failed it, for the error rate. Answers the
     * contracts define ({@code NOT_FOUND}, {@code FAILED_PRECONDITION}, {@code OUT_OF_RANGE}, ...)
     * and the adapter's own cancellations are not failures.
     *
     * @param code the status code
     * @return true for {@code UNAVAILABLE}, {@code DEADLINE_EXCEEDED}, {@code INTERNAL},
     *     {@code UNKNOWN}, {@code DATA_LOSS}, {@code RESOURCE_EXHAUSTED}, {@code UNIMPLEMENTED},
     *     {@code UNAUTHENTICATED} and {@code PERMISSION_DENIED}
     */
    public static boolean isServiceError(@NonNull Status.Code code) {
        switch (code) {
            case UNAVAILABLE:
            case DEADLINE_EXCEEDED:
            case INTERNAL:
            case UNKNOWN:
            case DATA_LOSS:
            case RESOURCE_EXHAUSTED:
            case UNIMPLEMENTED:
            case UNAUTHENTICATED:
            case PERMISSION_DENIED:
                return true;
            default:
                return false;
        }
    }

    private void recordCall(MethodDescriptor<?, ?> method, Status status, long durationNanos) {
        try {
            ServiceCallMonitor.Settings s = configuration().serviceTriggerSettings();
            boolean failed = isServiceError(status.getCode());
            if (status.getCode() == Status.Code.UNIMPLEMENTED) {
                calls.recordUnimplemented(serviceName() + " does not implement " + method.getFullMethodName()
                        + " (older than the adapter)");
            }
            calls.recordCall(s, failed, failed ? method.getBareMethodName() + ": " + status.getCode()
                    + (status.getDescription() == null ? "" : " " + status.getDescription()) : null,
                    !failed && isLatencyMeasured(method), durationNanos);
        } catch (RuntimeException e) {
            // Never let bookkeeping break a call (for example while Jenkins shuts down).
            logger().log(Level.FINE, "could not record a call", e);
        }
    }

    /**
     * Adds call recording to a stub, for the rollback triggers. {@link #withCallDefaults} already
     * does this; use it alone only for a stub that must have no deadline (a long-lived stream).
     *
     * @param stub a fresh stub on {@link #channel()}
     * @param <S> the stub type
     * @return the stub with recording
     */
    @NonNull
    public <S extends AbstractStub<S>> S withCallRecording(@NonNull S stub) {
        return stub.withInterceptors(callRecorder);
    }

    /**
     * The first service rollback trigger exceeded: version mismatch, error rate or p99 latency
     * (docs/10-migration-plan.md §10.3). Never does network I/O.
     *
     * @return the problem, or null (always null while the adapter is not active)
     */
    @CheckForNull
    public String serviceProblem() {
        AbstractServiceConfiguration cfg = configuration();
        if (!cfg.isActive()) {
            return null;
        }
        return calls.problem(cfg.serviceTriggerSettings(), serviceName());
    }

    /**
     * Starts new windows for the service triggers.
     *
     * @param afterRollback true after an automatic rollback (each trigger then needs one full
     *     window of new evidence), false after an administrator's reset
     */
    public void restartServiceWindows(boolean afterRollback) {
        calls.restart(afterRollback, configuration().serviceTriggerSettings());
    }

    /** @return the trigger windows' counts in one line, for the configuration page */
    @NonNull
    public String describeServiceCalls() {
        return calls.describe(configuration().serviceTriggerSettings());
    }

    /** @return the logger for health changes; the adapter's own, so log settings stay per adapter */
    protected abstract @NonNull Logger logger();

    /**
     * Says what a health state means for users, for the log line written on a change, for
     * example "new Pipeline builds use stock log storage".
     *
     * @param h the new health
     * @return the consequence
     */
    protected abstract @NonNull String consequence(@NonNull ServiceHealth h);

    /** @return prefix of problems that mean "reachable but not compatible": shown as such in the UI */
    public final @NonNull String incompatiblePrefix() {
        return serviceName() + " is not compatible with this adapter: ";
    }

    /**
     * Returns the channel for these settings, replacing the previous one if they changed.
     * Creating a channel does not connect; it does no network I/O. It may read the credential
     * store, and is never called while a Jenkins lock is held.
     *
     * @param settings the channel settings
     * @return the shared channel
     * @throws StatusRuntimeException {@code FAILED_PRECONDITION} if the TLS settings can't be used
     */
    @NonNull
    public ManagedChannel channel(@NonNull ChannelSettings settings) {
        synchronized (lock) {
            if (channel != null && settings.equals(channelSettings)) {
                return channel;
            }
        }
        return install(settings, GrpcChannels.resolve(settings));
    }

    private ManagedChannel install(ChannelSettings settings, GrpcChannels.Material m) {
        ManagedChannel old;
        ManagedChannel result;
        synchronized (lock) {
            if (channel != null && settings.equals(channelSettings) && m.fingerprint().equals(channelFingerprint)) {
                return channel;
            }
            old = channel;
            channel = newChannel(new ChannelTarget(settings.address(), m.credentials()));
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
    public ManagedChannel channel() {
        return channel(configuration().channelSettings());
    }

    /**
     * Prepares a stub for one call: trace propagation, the traceparent if there is one, and the
     * configured deadline. Create a stub per call, so the deadline counts from that call.
     *
     * @param stub a fresh stub on {@link #channel()}
     * @param traceparent W3C trace context to send, or null
     * @param <S> the stub type
     * @return the stub with the defaults applied
     */
    @NonNull
    public <S extends AbstractStub<S>> S withCallDefaults(@NonNull S stub, @CheckForNull String traceparent) {
        S s = stub.withInterceptors(Traceparent.INTERCEPTOR, callRecorder);
        // CallOptions rejects null values: set the option only when there is one.
        return (traceparent == null ? s : s.withOption(Traceparent.OPTION, traceparent))
                .withDeadlineAfter(configuration().getDeadlineSeconds(), TimeUnit.SECONDS);
    }

    /**
     * True if the last probe of the configured address succeeded. Never does network I/O.
     *
     * @return whether the service was reachable and compatible at the last probe
     */
    public boolean isUp() {
        return health == ServiceHealth.UP && healthAddress.equals(configuration().getAddress());
    }

    /** @return a one-line description of the last probe, starting with the {@link ServiceHealth} name */
    @NonNull
    public String describeHealth() {
        return health + (healthAddress.isEmpty() ? "" : " (" + healthAddress + ")") + ": " + healthDetail;
    }

    /** Probes the configured address on a Jenkins timer thread. */
    public void probeAsync() {
        Timer.get().execute(this::probe);
    }

    /**
     * Probes the configured address now and records the result. Call off any Jenkins lock.
     * Also rebuilds the channel when the client certificate behind the same credential ID changed
     * (rotation), so a renewed certificate is used within one probe interval.
     */
    public void probe() {
        AbstractServiceConfiguration cfg = configuration();
        if (!cfg.isActive()) {
            record(ServiceHealth.UNKNOWN, "", "adapter disabled");
            return;
        }
        ChannelSettings s = cfg.channelSettings();
        String problem;
        try {
            ManagedChannel ch = install(s, GrpcChannels.resolve(s));
            problem = probe(ch, cfg.getDeadlineSeconds(), s.tls());
        } catch (StatusRuntimeException e) {
            problem = GrpcChannels.describe(e, s.tls(), serviceName());
        }
        ServiceHealth h = problem == null ? ServiceHealth.UP
                : problem.startsWith(incompatiblePrefix()) ? ServiceHealth.INCOMPATIBLE : ServiceHealth.DOWN;
        if (!s.address().equals(healthAddress)) {
            // Another service: the evidence about the previous one does not apply.
            calls.restart(false, cfg.serviceTriggerSettings());
        }
        calls.setProbeVersionProblem(h == ServiceHealth.INCOMPATIBLE ? problem : null);
        if (h != ServiceHealth.INCOMPATIBLE) {
            calls.recordProbe(cfg.serviceTriggerSettings(), h == ServiceHealth.UP, problem);
        }
        record(h, s.address(), problem == null ? "reachable and compatible (" + s.describe() + ")" : problem);
    }

    /**
     * One probe without changing the recorded health or the shared channel (for "Test connection").
     * Call off any Jenkins lock.
     *
     * @param s the settings to try
     * @param deadlineSeconds the deadline of each of the two calls
     * @return null if reachable and compatible, otherwise the problem
     */
    @CheckForNull
    public String probeOnce(@NonNull ChannelSettings s, int deadlineSeconds) {
        ManagedChannel ch;
        try {
            ch = newChannel(new ChannelTarget(s.address(), GrpcChannels.resolve(s).credentials()));
        } catch (StatusRuntimeException e) {
            return GrpcChannels.describe(e, s.tls(), serviceName());
        }
        try {
            return probe(ch, deadlineSeconds, s.tls());
        } finally {
            ch.shutdownNow();
        }
    }

    /**
     * Two calls, each with the deadline: the standard {@code grpc.health.v1.Health/Check} for
     * {@link #healthServiceName()} must answer {@code SERVING}, and
     * {@code jr.common.v1.InfoService/GetInfo} must list {@link #requiredApi()} (the
     * minimum-version check, docs/03-architecture.md §3.4).
     *
     * @return null if usable, otherwise the problem
     */
    @CheckForNull
    private String probe(ManagedChannel ch, int deadlineSeconds, boolean tls) {
        String service = serviceName();
        try {
            HealthCheckResponse h = HealthGrpc.newBlockingStub(ch)
                    .withDeadlineAfter(deadlineSeconds, TimeUnit.SECONDS)
                    .check(HealthCheckRequest.newBuilder().setService(healthServiceName()).build());
            if (h.getStatus() != HealthCheckResponse.ServingStatus.SERVING) {
                return service + " is not serving: health status " + h.getStatus();
            }
        } catch (StatusRuntimeException e) {
            Status.Code code = e.getStatus().getCode();
            if (code == Status.Code.UNIMPLEMENTED || code == Status.Code.NOT_FOUND) {
                return incompatiblePrefix() + "it does not report " + healthServiceName()
                        + " in grpc.health.v1 (too old, or not " + service + ")";
            }
            return GrpcChannels.describe(e, tls, service);
        } catch (RuntimeException e) {
            return service + " not reachable: " + e;
        }
        try {
            GetInfoResponse info = InfoServiceGrpc.newBlockingStub(ch)
                    .withDeadlineAfter(deadlineSeconds, TimeUnit.SECONDS)
                    .getInfo(GetInfoRequest.getDefaultInstance());
            if (!info.getApiPackagesList().contains(requiredApi())) {
                return incompatiblePrefix() + info.getService() + " " + info.getVersion() + " supports "
                        + info.getApiPackagesList() + ", but the adapter needs " + requiredApi();
            }
            return null;
        } catch (StatusRuntimeException e) {
            if (e.getStatus().getCode() == Status.Code.UNIMPLEMENTED) {
                return incompatiblePrefix() + "it has no jr.common.v1.InfoService (too old)";
            }
            return GrpcChannels.describe(e, tls, service);
        } catch (RuntimeException e) {
            return service + " not reachable: " + e;
        }
    }

    private void record(ServiceHealth h, String address, String detail) {
        ServiceHealth before = health;
        health = h;
        healthAddress = address;
        healthDetail = detail;
        if (before != h) {
            Level level = h == ServiceHealth.DOWN || h == ServiceHealth.INCOMPATIBLE ? Level.WARNING : Level.INFO;
            logger().log(level, "{0} health {1} -> {2} ({3}): {4}; {5}",
                    new Object[] {serviceName(), before, h, address, detail, consequence(h)});
        }
    }

    /** Shuts the shared channel down. The next use builds a new one. */
    public void close() {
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
