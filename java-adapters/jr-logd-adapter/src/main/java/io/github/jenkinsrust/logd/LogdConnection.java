package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.init.TermMilestone;
import hudson.init.Terminator;
import io.github.jenkinsrust.common.AbstractServiceConfiguration;
import io.github.jenkinsrust.common.CallKind;
import io.github.jenkinsrust.common.ChannelTarget;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealth;
import io.github.jenkinsrust.proto.logd.v1.LogServiceGrpc;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import io.github.jenkinsrust.shaded.io.grpc.MethodDescriptor;
import java.util.function.Function;
import java.util.function.LongSupplier;
import java.util.logging.Logger;

/**
 * The gRPC channel to jr-logd and its last known health (shared logic in {@link ServiceConnection},
 * jr-common-adapter).
 *
 * <p>Health is probed in the background ({@link LogdHealthProbe}, after a configuration change,
 * and on demand from the "Test connection" button). {@link LogdLogStorageFactory} only reads the
 * cached result, so deciding a build's storage never does network I/O, and never does it while a
 * Jenkins lock may be held (docs/03-architecture.md §3.7).
 *
 * <p>Every stub handed out carries a deadline.
 */
@Extension
public class LogdConnection extends ServiceConnection {

    private static final Logger LOGGER = Logger.getLogger(LogdConnection.class.getName());

    /**
     * jr-logd answers Read with up to 4 MiB of data plus framing, above grpc-java's 4 MiB default.
     */
    static final int MAX_INBOUND_MESSAGE_BYTES = 8 * 1024 * 1024;

    /** The production channel factory. */
    static final Function<ChannelTarget, ManagedChannel> DEFAULT_CHANNEL_FACTORY =
            t -> GrpcChannels.newChannel(t, MAX_INBOUND_MESSAGE_BYTES);

    /** Builds channels. Tests replace it with an in-process channel factory. */
    static volatile Function<ChannelTarget, ManagedChannel> channelFactory = DEFAULT_CHANNEL_FACTORY;

    /** The clock of the rollback trigger windows. Tests replace it to move time. */
    static volatile LongSupplier clock = System::nanoTime;

    /** The API package this adapter speaks; jr-logd must list it in GetInfo. */
    static final String REQUIRED_API = "jr.logd.v1";
    /** The name jr-logd reports in the standard health service. */
    static final String HEALTH_SERVICE = "jr.logd.v1.LogService";
    /** The service's name in messages. */
    static final String SERVICE = "jr-logd";

    /** @return the singleton */
    public static @NonNull LogdConnection get() {
        return ExtensionList.lookupSingleton(LogdConnection.class);
    }

    @Override
    protected @NonNull AbstractServiceConfiguration configuration() {
        return JrLogdConfiguration.get();
    }

    @Override
    protected @NonNull String serviceName() {
        return SERVICE;
    }

    @Override
    protected @NonNull String requiredApi() {
        return REQUIRED_API;
    }

    @Override
    protected @NonNull String healthServiceName() {
        return HEALTH_SERVICE;
    }

    @Override
    protected @NonNull ManagedChannel newChannel(@NonNull ChannelTarget target) {
        return channelFactory.apply(target);
    }

    @Override
    protected @NonNull Logger logger() {
        return LOGGER;
    }

    @Override
    protected @NonNull String consequence(@NonNull ServiceHealth h) {
        return "new Pipeline builds use " + (h == ServiceHealth.UP ? "the adapter" : "stock log storage");
    }

    @Override
    protected long nanoTime() {
        return clock.getAsLong();
    }

    /**
     * {@code Read} is a bulk read: the adapter asks for one page of at most 1 MiB
     * ({@link ShadowSession#READ_PAGE_BYTES}), and its sample is the time to that page, judged
     * against the bulk budget. {@code Append} and {@code Tail} are streams and stay untimed. The
     * other unary calls ({@code Open}, {@code Stat}, {@code Close}, {@code Delete}) are control calls.
     */
    @Override
    protected @NonNull CallKind callKind(@NonNull MethodDescriptor<?, ?> method) {
        return method.equals(LogServiceGrpc.getReadMethod()) ? CallKind.BULK : super.callKind(method);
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
        return withCallDefaults(LogServiceGrpc.newBlockingStub(channel()), traceparent);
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
        return withCallDefaults(LogServiceGrpc.newStub(channel()), traceparent);
    }

    /** Shuts the channel down when Jenkins stops. */
    @Terminator(after = TermMilestone.COMPLETED)
    public static void shutdown() {
        LogdConnection c = ExtensionList.lookup(LogdConnection.class).get(LogdConnection.class);
        if (c != null) {
            c.close();
        }
    }
}
