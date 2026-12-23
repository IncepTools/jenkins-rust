package io.github.jenkinsrust.artifacts;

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
import io.github.jenkinsrust.proto.artifacts.v1.ArtifactServiceGrpc;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import io.github.jenkinsrust.shaded.io.grpc.MethodDescriptor;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import java.util.logging.Logger;

/**
 * The gRPC channel to jr-artifacts and its last known health (shared logic in
 * {@link ServiceConnection}, jr-common-adapter).
 *
 * <p>Health is probed in the background ({@link ArtifactsHealthProbe}, after a configuration
 * change, and on demand from the "Test connection" button). {@link JrArtifactManagerFactory} only
 * reads the cached result, so choosing a build's artifact manager (which core does while holding
 * the build's lock) never does network I/O.
 *
 * <p>Every stub handed out carries a deadline: the configured per-call deadline for control
 * calls, and the longer transfer deadline for an {@code Upload} stream, which carries a whole file.
 */
@Extension
public class ArtifactsConnection extends ServiceConnection {

    private static final Logger LOGGER = Logger.getLogger(ArtifactsConnection.class.getName());

    /**
     * A List page holds up to 1000 entries with paths of up to 4096 bytes, above grpc-java's
     * 4 MiB default; Read messages carry up to 1 MiB.
     */
    static final int MAX_INBOUND_MESSAGE_BYTES = 8 * 1024 * 1024;

    /** The production channel factory. */
    static final Function<ChannelTarget, ManagedChannel> DEFAULT_CHANNEL_FACTORY =
            t -> GrpcChannels.newChannel(t, MAX_INBOUND_MESSAGE_BYTES);

    /** Builds channels. Tests replace it with an in-process channel factory. */
    static volatile Function<ChannelTarget, ManagedChannel> channelFactory = DEFAULT_CHANNEL_FACTORY;

    /** The API package this adapter speaks; jr-artifacts must list it in GetInfo. */
    static final String REQUIRED_API = "jr.artifacts.v1";
    /** The name jr-artifacts reports in the standard health service. */
    static final String HEALTH_SERVICE = "jr.artifacts.v1.ArtifactService";
    /** The service's name in messages. */
    static final String SERVICE = "jr-artifacts";

    /** @return the singleton */
    public static @NonNull ArtifactsConnection get() {
        return ExtensionList.lookupSingleton(ArtifactsConnection.class);
    }

    @Override
    protected @NonNull AbstractServiceConfiguration configuration() {
        return JrArtifactsConfiguration.get();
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
        return h == ServiceHealth.UP
                ? "new builds that archive artifacts use the adapter"
                : "new builds use the stock artifact manager; builds served from jr-artifacts fall back to the stock archive";
    }

    /**
     * {@code Read} is a bulk read: one window of at most {@link RangedReadInputStream#WINDOW} bytes,
     * streamed in messages of at most 1 MiB. Its sample is the time to the first message (the
     * service fetches and verifies the first stored chunk before sending it), judged against the
     * bulk budget. {@code Upload} is a stream whose time grows with the file and stays untimed. The
     * unary calls ({@code BeginArchive}, {@code Commit}, {@code List}, {@code Stat},
     * {@code Delete}) are control calls.
     */
    @Override
    protected @NonNull CallKind callKind(@NonNull MethodDescriptor<?, ?> method) {
        return method.equals(ArtifactServiceGrpc.getReadMethod()) ? CallKind.BULK : super.callKind(method);
    }

    /**
     * @param traceparent W3C trace context to send, or null
     * @return a blocking stub with the configured deadline; create one per call
     */
    @NonNull
    ArtifactServiceGrpc.ArtifactServiceBlockingStub blocking(@CheckForNull String traceparent) {
        return withCallDefaults(ArtifactServiceGrpc.newBlockingStub(channel()), traceparent);
    }

    /**
     * @param traceparent W3C trace context to send, or null
     * @return an async stub with the transfer deadline, for one {@code Upload} stream
     */
    @NonNull
    ArtifactServiceGrpc.ArtifactServiceStub transfer(@CheckForNull String traceparent) {
        return withCallDefaults(ArtifactServiceGrpc.newStub(channel()), traceparent)
                .withDeadlineAfter(JrArtifactsConfiguration.get().getTransferDeadlineSeconds(), TimeUnit.SECONDS);
    }

    /** Shuts the channel down when Jenkins stops. */
    @Terminator(after = TermMilestone.COMPLETED)
    public static void shutdown() {
        ArtifactsConnection c = ExtensionList.lookup(ArtifactsConnection.class).get(ArtifactsConnection.class);
        if (c != null) {
            c.close();
        }
    }
}
