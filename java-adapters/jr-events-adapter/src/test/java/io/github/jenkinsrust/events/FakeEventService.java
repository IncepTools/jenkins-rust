package io.github.jenkinsrust.events;

import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
import io.github.jenkinsrust.proto.events.v1.AckRequest;
import io.github.jenkinsrust.proto.events.v1.AckResponse;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.EventServiceGrpc;
import io.github.jenkinsrust.proto.events.v1.GetStatusRequest;
import io.github.jenkinsrust.proto.events.v1.GetStatusResponse;
import io.github.jenkinsrust.proto.events.v1.SubscribeRequest;
import io.github.jenkinsrust.shaded.io.grpc.Grpc;
import io.github.jenkinsrust.shaded.io.grpc.InsecureServerCredentials;
import io.github.jenkinsrust.shaded.io.grpc.Server;
import io.github.jenkinsrust.shaded.io.grpc.ServerBuilder;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckRequest;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthGrpc;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessChannelBuilder;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessServerBuilder;
import io.github.jenkinsrust.shaded.io.grpc.stub.ServerCallStreamObserver;
import io.github.jenkinsrust.shaded.io.grpc.stub.StreamObserver;
import java.io.IOException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * In-process stand-in for jr-events that follows the v1 contract closely enough for the adapter:
 * queue order, at most {@code max_in_flight} unacknowledged per subscriber, redelivery with a higher
 * {@code delivery_attempt} to the next subscriber, one subscriber at a time (a new Subscribe takes
 * over and completes the older stream), and Ack that ignores unknown sequences.
 */
final class FakeEventService extends EventServiceGrpc.EventServiceImplBase {

    private final class Sub {
        final ServerCallStreamObserver<Event> out;
        final int max;
        final Set<Long> inFlight = new HashSet<>();

        Sub(ServerCallStreamObserver<Event> out, int max) {
            this.out = out;
            this.max = max;
        }
    }

    // Guarded by this.
    private final TreeMap<Long, Event> queue = new TreeMap<>();
    private final Map<Long, Integer> attempts = new HashMap<>();
    private final List<Long> acked = new ArrayList<>();
    private long nextSequence = 1;
    private Sub sub;

    final AtomicInteger calls = new AtomicInteger();
    final AtomicInteger subscribes = new AtomicInteger();
    final AtomicInteger acks = new AtomicInteger();
    volatile int lastMaxInFlight;
    volatile boolean down;
    volatile boolean observeOnlyMode = true;

    /** In-process name; starts with "localhost:" so the adapter treats it as a loopback address. */
    volatile String name = "localhost:jr-events-fake-" + UUID.randomUUID();
    private Server server;

    void start() throws IOException {
        server = register(InProcessServerBuilder.forName(name)).build().start();
        EventsConnection.channelFactory = t -> InProcessChannelBuilder.forName(t.address()).build();
    }

    /**
     * Starts on a loopback TCP port instead, so the adapter uses its production channel (Netty,
     * HTTP/2 over TCP) and calls cost a real round trip, as they do against jr-events.
     */
    void startTcp() throws IOException {
        server = register(Grpc.newServerBuilderForPort(0, InsecureServerCredentials.create())).build().start();
        name = "localhost:" + server.getPort();
        EventsConnection.channelFactory = EventsConnection.DEFAULT_CHANNEL_FACTORY;
    }

    private ServerBuilder<?> register(ServerBuilder<?> b) {
        return b
                .addService(this)
                .addService(new HealthGrpc.HealthImplBase() {
                    @Override
                    public void check(HealthCheckRequest req, StreamObserver<HealthCheckResponse> o) {
                        if (unavailable(o)) {
                            return;
                        }
                        if (!req.getService().isEmpty() && !req.getService().equals("jr.events.v1.EventService")) {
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
                        o.onNext(GetInfoResponse.newBuilder().setService("jr-events").setVersion("0.0.0-fake")
                                .setGitCommit("unknown").addApiPackages("grpc.health.v1").addApiPackages("jr.common.v1")
                                .addApiPackages("jr.events.v1").build());
                        o.onCompleted();
                    }
                });
    }

    void stop() {
        synchronized (this) {
            sub = null;
        }
        if (server != null) {
            server.shutdownNow();
        }
        EventsConnection.channelFactory = EventsConnection.DEFAULT_CHANNEL_FACTORY;
    }

    private boolean unavailable(StreamObserver<?> o) {
        calls.incrementAndGet();
        if (down) {
            o.onError(Status.UNAVAILABLE.withDescription("fake is down").asRuntimeException());
            return true;
        }
        return false;
    }

    /** Queues an event (as an accepted webhook) and returns its sequence. */
    synchronized long add(Event.Builder event) {
        long seq = nextSequence++;
        queue.put(seq, event.setSequence(seq).setReceivedUnixMillis(System.currentTimeMillis()).build());
        pump();
        return seq;
    }

    synchronized boolean queued(long seq) {
        return queue.containsKey(seq);
    }

    synchronized int queuedCount() {
        return queue.size();
    }

    synchronized List<Long> acked() {
        return new ArrayList<>(acked);
    }

    synchronized int attempts(long seq) {
        return attempts.getOrDefault(seq, 0);
    }

    synchronized boolean subscribed() {
        return sub != null;
    }

    /** Ends the current stream as jr-events does on shutdown; unacknowledged events become deliverable. */
    synchronized void endStream() {
        if (sub != null) {
            Sub s = sub;
            sub = null;
            s.out.onCompleted();
        }
    }

    /** Forgets the subscriber without telling it (a connection lost without notice). */
    synchronized void forgetSubscriber() {
        sub = null;
    }

    private void pump() {
        Sub s = sub;
        if (s == null) {
            return;
        }
        for (Map.Entry<Long, Event> e : queue.entrySet()) {
            if (s.inFlight.size() >= s.max) {
                return;
            }
            long seq = e.getKey();
            if (s.inFlight.add(seq)) {
                int attempt = attempts.merge(seq, 1, Integer::sum);
                s.out.onNext(e.getValue().toBuilder().setDeliveryAttempt(attempt).build());
            }
        }
    }

    @Override
    public void subscribe(SubscribeRequest req, StreamObserver<Event> o) {
        if (unavailable(o)) {
            return;
        }
        subscribes.incrementAndGet();
        lastMaxInFlight = req.getMaxInFlight();
        ServerCallStreamObserver<Event> out = (ServerCallStreamObserver<Event>) o;
        int max = req.getMaxInFlight() == 0 ? 64 : Math.min(req.getMaxInFlight(), 1024);
        Sub s = new Sub(out, max);
        out.setOnCancelHandler(() -> {
            synchronized (FakeEventService.this) {
                if (sub == s) {
                    sub = null;
                }
            }
        });
        synchronized (this) {
            Sub old = sub;
            sub = s;
            if (old != null) {
                old.out.onCompleted(); // takeover
            }
            pump();
        }
    }

    @Override
    public void ack(AckRequest req, StreamObserver<AckResponse> o) {
        if (unavailable(o)) {
            return;
        }
        acks.incrementAndGet();
        int removed = 0;
        synchronized (this) {
            for (long seq : req.getSequencesList()) {
                if (queue.remove(seq) != null) {
                    removed++;
                    acked.add(seq);
                }
                if (sub != null) {
                    sub.inFlight.remove(seq);
                }
            }
            pump();
        }
        o.onNext(AckResponse.newBuilder().setRemoved(removed).build());
        o.onCompleted();
    }

    @Override
    public void getStatus(GetStatusRequest req, StreamObserver<GetStatusResponse> o) {
        if (unavailable(o)) {
            return;
        }
        GetStatusResponse r;
        synchronized (this) {
            r = GetStatusResponse.newBuilder()
                    .setQueued(queue.size())
                    .setInFlight(sub == null ? 0 : sub.inFlight.size())
                    .setQueuedBytes(queue.values().stream().mapToLong(e -> e.getPayload().size()).sum())
                    .setObserveOnly(observeOnlyMode)
                    .setSubscribed(sub != null)
                    .setOldestReceivedUnixMillis(queue.isEmpty() ? 0 : queue.firstEntry().getValue().getReceivedUnixMillis())
                    .build();
        }
        o.onNext(r);
        o.onCompleted();
    }
}
