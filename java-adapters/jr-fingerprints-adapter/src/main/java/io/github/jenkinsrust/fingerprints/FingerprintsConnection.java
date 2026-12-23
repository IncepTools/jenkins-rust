package io.github.jenkinsrust.fingerprints;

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
import io.github.jenkinsrust.proto.fingerprints.v1.FingerprintServiceGrpc;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import java.util.logging.Logger;

/**
 * The gRPC channel to jr-fingerprints and its last known health (shared logic in
 * {@link ServiceConnection}, jr-common-adapter).
 *
 * <p>Health is probed in the background ({@link FingerprintsHealthProbe}, after a configuration
 * change, and on demand from the "Test connection" button). Decisions such as "copy this save" or
 * "serve this fingerprint from the stock file" only read the cached result.
 *
 * <p>Every stub handed out carries the configured deadline. Fingerprint calls carry no
 * traceparent: {@code FingerprintStorage} methods are not given the build they are for.
 */
@Extension
public class FingerprintsConnection extends ServiceConnection {

    private static final Logger LOGGER = Logger.getLogger(FingerprintsConnection.class.getName());

    /**
     * jr-fingerprints accepts records up to {@code max_record_bytes} (4 MiB by default) and returns
     * them whole in Load: allow that plus framing, above grpc-java's 4 MiB default.
     */
    static final int MAX_INBOUND_MESSAGE_BYTES = 8 * 1024 * 1024;

    /** The production channel factory. */
    static final Function<ChannelTarget, ManagedChannel> DEFAULT_CHANNEL_FACTORY =
            t -> GrpcChannels.newChannel(t, MAX_INBOUND_MESSAGE_BYTES);

    /** Builds channels. Tests replace it with an in-process channel factory. */
    static volatile Function<ChannelTarget, ManagedChannel> channelFactory = DEFAULT_CHANNEL_FACTORY;

    /** The API package this adapter speaks; jr-fingerprints must list it in GetInfo. */
    static final String REQUIRED_API = "jr.fingerprints.v1";
    /** The name jr-fingerprints reports in the standard health service. */
    static final String HEALTH_SERVICE = "jr.fingerprints.v1.FingerprintService";
    /** The service's name in messages. */
    static final String SERVICE = "jr-fingerprints";

    /** @return the singleton */
    public static @NonNull FingerprintsConnection get() {
        return ExtensionList.lookupSingleton(FingerprintsConnection.class);
    }

    @Override
    protected @NonNull AbstractServiceConfiguration configuration() {
        return JrFingerprintsConfiguration.get();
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
        if (JrFingerprintStorage.isSelected()) {
            return h == ServiceHealth.UP
                    ? "fingerprints are stored in jr-fingerprints"
                    : "fingerprints still in stock files are served from them; others can't be loaded or saved";
        }
        return h == ServiceHealth.UP
                ? "stock fingerprint saves are copied to jr-fingerprints"
                : "stock fingerprint saves are not copied (the next sync catches up)";
    }

    /** @return a blocking stub with the configured deadline; create one per call */
    @NonNull
    FingerprintServiceGrpc.FingerprintServiceBlockingStub blocking() {
        return withCallDefaults(FingerprintServiceGrpc.newBlockingStub(channel()), null);
    }

    /**
     * A stub for {@code LoadBatch} only: the configured deadline, but not recorded for the service
     * rollback triggers. {@code LoadBatch} is an optimisation the adapter falls back from
     * ({@link BatchReader}): a service older than it answers {@code UNIMPLEMENTED}, which the
     * triggers would take as a version mismatch and roll the adapter back for. Its time also grows
     * with the records it returns, so it is no latency sample. The per-record calls the adapter
     * falls back to are recorded as usual.
     *
     * @return a blocking stub with the configured deadline; create one per call
     */
    @NonNull
    FingerprintServiceGrpc.FingerprintServiceBlockingStub batchBlocking() {
        return FingerprintServiceGrpc.newBlockingStub(channel())
                .withDeadlineAfter(JrFingerprintsConfiguration.get().getDeadlineSeconds(), TimeUnit.SECONDS);
    }

    /** Shuts the channel down when Jenkins stops. */
    @Terminator(after = TermMilestone.COMPLETED)
    public static void shutdown() {
        FingerprintsConnection c = ExtensionList.lookup(FingerprintsConnection.class).get(FingerprintsConnection.class);
        if (c != null) {
            c.close();
        }
    }
}
