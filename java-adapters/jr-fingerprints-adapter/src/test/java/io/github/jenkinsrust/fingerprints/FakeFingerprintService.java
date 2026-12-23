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
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchRequest;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResponse;
import io.github.jenkinsrust.proto.fingerprints.v1.LoadBatchResult;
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
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ConcurrentSkipListMap;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Pattern;

/**
 * In-process stand-in for jr-fingerprints that follows the v1 contract closely enough for the
 * adapter: ids must be 32 lowercase hex characters, records are stored and returned as sent,
 * List pages through ids in ascending order with the last id as the token, LoadBatch answers a
 * prefix of its ids in order (at most {@link #batchResultsPerCall}, standing in for the service's
 * byte budget) and refuses more than {@link #maxBatchIds}.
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
    final AtomicInteger loadBatches = new AtomicInteger();
    /** LoadBatch answers UNIMPLEMENTED, like a service older than the RPC. */
    volatile boolean batchUnimplemented;
    /** LoadBatch refuses more ids than this (INVALID_ARGUMENT), like the service. */
    volatile int maxBatchIds = 1000;
    /** LoadBatch answers at most this many results per call (the service's byte budget). */
    volatile int batchResultsPerCall = Integer.MAX_VALUE;
    /** The LoadBatch call with this number (1-based) fails with DEADLINE_EXCEEDED; 0 = never. */
    volatile int failBatchCall;
    /** Ids LoadBatch reports as failed (unreadable record), as the service does for corrupt ones. */
    final Set<String> unreadable = ConcurrentHashMap.newKeySet();
    /** Runs after LoadBatch has read its records and before it answers. */
    volatile Runnable afterBatchRead;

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
        if (unreadable.contains(req.getId())) {
            o.onError(Status.DATA_LOSS.withDescription("fake corrupt record").asRuntimeException());
            return;
        }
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

    @Override
    public void loadBatch(LoadBatchRequest req, StreamObserver<LoadBatchResponse> o) {
        if (batchUnimplemented) {
            super.loadBatch(req, o);
            return;
        }
        if (unavailable(o)) {
            return;
        }
        int call = loadBatches.incrementAndGet();
        if (call == failBatchCall) {
            o.onError(Status.DEADLINE_EXCEEDED.withDescription("fake deadline").asRuntimeException());
            return;
        }
        if (req.getIdsCount() > maxBatchIds) {
            o.onError(Status.INVALID_ARGUMENT.withDescription("too many ids").asRuntimeException());
            return;
        }
        for (String id : req.getIdsList()) {
            if (badId(id, o)) {
                return;
            }
        }
        LoadBatchResponse.Builder b = LoadBatchResponse.newBuilder();
        for (String id : req.getIdsList()) {
            if (b.getResultsCount() == batchResultsPerCall) {
                break;
            }
            LoadBatchResult.Builder r = LoadBatchResult.newBuilder().setId(id);
            Fingerprint f = records.get(id);
            if (unreadable.contains(id)) {
                r.setFailed(true);
            } else if (f != null) {
                r.setFound(true).setFingerprint(corruptLoads ? f.toBuilder().setFileName(f.getFileName() + "-corrupt").build() : f);
            }
            b.addResults(r);
        }
        Runnable hook = afterBatchRead;
        if (hook != null) {
            hook.run();
        }
        o.onNext(b.build());
        o.onCompleted();
    }
}
