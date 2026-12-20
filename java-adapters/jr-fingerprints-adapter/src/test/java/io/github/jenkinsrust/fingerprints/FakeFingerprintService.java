package io.github.jenkinsrust.fingerprints;

import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
import io.github.jenkinsrust.proto.fingerprints.v1.DeleteRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.DeleteResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint;
import io.github.jenkinsrust.proto.fingerprints.v1.FingerprintServiceGrpc;
import io.github.jenkinsrust.proto.fingerprints.v1.IsReadyRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.IsReadyResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.ListRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.ListResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.SaveRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.SaveResponse;
import io.github.jenkinsrust.shaded.io.grpc.Server;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckRequest;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthGrpc;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessChannelBuilder;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessServerBuilder;
import io.github.jenkinsrust.shaded.io.grpc.stub.StreamObserver;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.NavigableMap;
import java.util.UUID;
import java.util.concurrent.ConcurrentSkipListMap;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Pattern;

/**
 * In-process stand-in for jr-fingerprints that follows the v1 contract closely enough for the
 * adapter: ids must be 32 lowercase hex characters, records are stored and returned as sent,
 * List pages through ids in ascending order with the last id as the token.
 */
final class FakeFingerprintService extends FingerprintServiceGrpc.FingerprintServiceImplBase {

    private static final Pattern ID = Pattern.compile("[0-9a-f]{32}");

    final NavigableMap<String, Fingerprint> records = new ConcurrentSkipListMap<>();
    final AtomicInteger saves = new AtomicInteger();
    final AtomicInteger loads = new AtomicInteger();
    final AtomicInteger deletes = new AtomicInteger();
    final AtomicInteger calls = new AtomicInteger();
    volatile boolean down;
    /** Load returns the stored record with its file name changed. */
    volatile boolean corruptLoads;
    /** Small pages, to exercise pagination. */
    volatile int pageSize = 2;

    /** In-process name; starts with "localhost:" so the adapter treats it as a loopback address. */
    final String name = "localhost:jr-fingerprints-fake-" + UUID.randomUUID();
    private Server server;

    void start() throws IOException {
        server = InProcessServerBuilder.forName(name)
                .addService(this)
                .addService(new HealthGrpc.HealthImplBase() {
                    @Override
                    public void check(HealthCheckRequest req, StreamObserver<HealthCheckResponse> o) {
                        if (unavailable(o)) {
                            return;
                        }
                        if (!req.getService().isEmpty() && !req.getService().equals("jr.fingerprints.v1.FingerprintService")) {
                            o.onError(Status.NOT_FOUND.asRuntimeException());
                            return;
                        }
                        o.onNext(HealthCheckResponse.newBuilder().setStatus(HealthCheckResponse.ServingStatus.SERVING).build());
                        o.onCompleted();
                    }
                })
                .addService(new InfoServiceGrpc.InfoServiceImplBase() {
                    @Override
                    public void getInfo(GetInfoRequest req, StreamObserver<GetInfoResponse> o) {
                        if (unavailable(o)) {
                            return;
                        }
                        o.onNext(GetInfoResponse.newBuilder().setService("jr-fingerprints").setVersion("0.0.0-fake")
                                .setGitCommit("unknown").addApiPackages("jr.common.v1").addApiPackages("jr.fingerprints.v1").build());
                        o.onCompleted();
                    }
                })
                .build()
                .start();
        FingerprintsConnection.channelFactory = t -> InProcessChannelBuilder.forName(t.address()).build();
    }

    void stop() {
        if (server != null) {
            server.shutdownNow();
        }
        FingerprintsConnection.channelFactory = FingerprintsConnection.DEFAULT_CHANNEL_FACTORY;
    }

    private boolean unavailable(StreamObserver<?> o) {
        calls.incrementAndGet();
        if (down) {
            o.onError(Status.UNAVAILABLE.withDescription("fake is down").asRuntimeException());
            return true;
        }
        return false;
    }

    private static boolean badId(String id, StreamObserver<?> o) {
        if (!ID.matcher(id).matches()) {
            o.onError(Status.INVALID_ARGUMENT.withDescription("bad id").asRuntimeException());
            return true;
        }
        return false;
    }

    @Override
    public void save(SaveRequest req, StreamObserver<SaveResponse> o) {
        if (unavailable(o) || badId(req.getFingerprint().getId(), o)) {
            return;
        }
        saves.incrementAndGet();
        records.put(req.getFingerprint().getId(), req.getFingerprint());
        o.onNext(SaveResponse.getDefaultInstance());
        o.onCompleted();
    }

    @Override
    public void load(LoadRequest req, StreamObserver<LoadResponse> o) {
        if (unavailable(o) || badId(req.getId(), o)) {
            return;
        }
        loads.incrementAndGet();
        Fingerprint f = records.get(req.getId());
        LoadResponse.Builder b = LoadResponse.newBuilder().setFound(f != null);
        if (f != null) {
            b.setFingerprint(corruptLoads ? f.toBuilder().setFileName(f.getFileName() + "-corrupt").build() : f);
        }
        o.onNext(b.build());
        o.onCompleted();
    }

    @Override
    public void delete(DeleteRequest req, StreamObserver<DeleteResponse> o) {
        if (unavailable(o) || badId(req.getId(), o)) {
            return;
        }
        deletes.incrementAndGet();
        records.remove(req.getId());
        o.onNext(DeleteResponse.getDefaultInstance());
        o.onCompleted();
    }

    @Override
    public void isReady(IsReadyRequest req, StreamObserver<IsReadyResponse> o) {
        o.onNext(IsReadyResponse.newBuilder().setReady(!down).build());
        o.onCompleted();
    }

    @Override
    public void list(ListRequest req, StreamObserver<ListResponse> o) {
        if (unavailable(o)) {
            return;
        }
        NavigableMap<String, Fingerprint> tail = req.getPageToken().isEmpty()
                ? records : records.tailMap(req.getPageToken(), false);
        List<String> ids = new ArrayList<>();
        for (String id : tail.keySet()) {
            if (ids.size() == pageSize) {
                break;
            }
            ids.add(id);
        }
        String next = ids.size() == pageSize && tail.size() > pageSize ? ids.get(ids.size() - 1) : "";
        o.onNext(ListResponse.newBuilder().addAllIds(ids).setNextPageToken(next).build());
        o.onCompleted();
    }
}
