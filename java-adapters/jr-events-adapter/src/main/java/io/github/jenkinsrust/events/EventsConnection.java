package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.init.TermMilestone;
import hudson.init.Terminator;
import io.github.jenkinsrust.common.AbstractServiceConfiguration;
import io.github.jenkinsrust.common.ChannelTarget;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.common.ServiceConnection;
import io.github.jenkinsrust.common.ServiceHealth;
import io.github.jenkinsrust.proto.events.v1.EventServiceGrpc;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import java.util.function.Function;
import java.util.logging.Logger;

/**
 * The gRPC channel to jr-events and its last known health (shared logic in
 * {@link ServiceConnection}, jr-common-adapter).
 *
 * <p>Unary calls ({@code Ack}, {@code GetStatus}) get the configured deadline through
 * {@link #blocking()}. The long-lived {@code Subscribe} stream has no deadline by design; the
 * {@link EventsSubscriber} ends and reopens it instead. Event calls carry no traceparent: a webhook
 * is not part of a build.
 */
@Extension
public class EventsConnection extends ServiceConnection {

    private static final Logger LOGGER = Logger.getLogger(EventsConnection.class.getName());

    /**
     * jr-events accepts webhook bodies up to {@code max_payload_bytes} (25 MiB by default) and
     * sends them whole in one {@code Event}: allow that plus headers and framing.
     */
    static final int MAX_INBOUND_MESSAGE_BYTES = 32 * 1024 * 1024;

    /** The production channel factory. */
    static final Function<ChannelTarget, ManagedChannel> DEFAULT_CHANNEL_FACTORY =
            t -> GrpcChannels.newChannel(t, MAX_INBOUND_MESSAGE_BYTES);

    /** Builds channels. Tests replace it with an in-process channel factory. */
    static volatile Function<ChannelTarget, ManagedChannel> channelFactory = DEFAULT_CHANNEL_FACTORY;

    /** The API package this adapter speaks; jr-events must list it in GetInfo. */
    static final String REQUIRED_API = "jr.events.v1";
    /** The name jr-events reports in the standard health service. */
    static final String HEALTH_SERVICE = "jr.events.v1.EventService";
    /** The service's name in messages. */
    static final String SERVICE = "jr-events";

    /** @return the singleton */
    public static @NonNull EventsConnection get() {
        return ExtensionList.lookupSingleton(EventsConnection.class);
    }

    @Override
    protected @NonNull AbstractServiceConfiguration configuration() {
        return JrEventsConfiguration.get();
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
                ? "the adapter subscribes to queued webhooks"
                : "queued webhooks wait in jr-events until it is reachable again";
    }

    /** @return a blocking stub with the configured deadline, for unary calls; create one per call */
    @NonNull
    EventServiceGrpc.EventServiceBlockingStub blocking() {
        return withCallDefaults(EventServiceGrpc.newBlockingStub(channel()), null);
    }

    /**
     * @return a blocking stub without a deadline, only for the long-lived Subscribe stream. Its end
     *     still counts for the service error rate.
     */
    @NonNull
    EventServiceGrpc.EventServiceBlockingStub streaming() {
        return withCallRecording(EventServiceGrpc.newBlockingStub(channel()));
    }

    /** Shuts the channel down when Jenkins stops. */
    @Terminator(after = TermMilestone.COMPLETED)
    public static void shutdown() {
        EventsConnection c = ExtensionList.lookup(EventsConnection.class).get(EventsConnection.class);
        if (c != null) {
            c.close();
        }
    }
}
