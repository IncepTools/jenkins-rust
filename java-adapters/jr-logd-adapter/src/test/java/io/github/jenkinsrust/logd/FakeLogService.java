package io.github.jenkinsrust.logd;

import io.github.jenkinsrust.common.Traceparent;
import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
import io.github.jenkinsrust.proto.logd.v1.AppendRequest;
import io.github.jenkinsrust.proto.logd.v1.AppendResponse;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.CloseRequest;
import io.github.jenkinsrust.proto.logd.v1.CloseResponse;
import io.github.jenkinsrust.proto.logd.v1.DeleteRequest;
import io.github.jenkinsrust.proto.logd.v1.DeleteResponse;
import io.github.jenkinsrust.proto.logd.v1.LogServiceGrpc;
import io.github.jenkinsrust.proto.logd.v1.OpenRequest;
import io.github.jenkinsrust.proto.logd.v1.OpenResponse;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.ReadResponse;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import io.github.jenkinsrust.proto.logd.v1.StatResponse;
import io.github.jenkinsrust.shaded.io.grpc.Server;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckRequest;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthCheckResponse;
import io.github.jenkinsrust.shaded.io.grpc.health.v1.HealthGrpc;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessChannelBuilder;
import io.github.jenkinsrust.shaded.io.grpc.inprocess.InProcessServerBuilder;
import io.github.jenkinsrust.shaded.io.grpc.stub.StreamObserver;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;

/** In-process stand-in for jr-logd that follows the v1 contract closely enough for the adapter. */
final class FakeLogService extends LogServiceGrpc.LogServiceImplBase {

    static final class Log {
        final ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        boolean closed;
        String token;
    }

    final Map<String, Log> logs = new ConcurrentHashMap<>();
    final AtomicInteger reads = new AtomicInteger();
    final AtomicInteger appends = new AtomicInteger();
    volatile boolean down;
    volatile boolean failAppend;
    /** Read returns the stored bytes with the first byte changed. */
    volatile boolean corruptReads;
    /** Stat answers after this many milliseconds: a slow service, for the p99 latency trigger. */
    volatile long statDelayMillis;
    /** Read answers after this many milliseconds: slow bulk reads, for the bulk p99 trigger. */
    volatile long readDelayMillis;
    volatile HealthCheckResponse.ServingStatus healthStatus = HealthCheckResponse.ServingStatus.SERVING;
    volatile java.util.List<String> apiPackages = java.util.List.of("jr.common.v1", "jr.logd.v1");

    /** In-process name; starts with "localhost:" so the adapter treats it as a loopback address. */
    final String name = "localhost:jr-logd-fake-" + UUID.randomUUID();
    /** Address to configure: {@link #name}, or {@code localhost:<port>} after {@link #startNetty}. */
    volatile String address = name;
    /** Every call's method and traceparent header (or "-" when absent). */
    final java.util.List<String> traceHeaders = new java.util.concurrent.CopyOnWriteArrayList<>();
    private Server server;

    /** Starts in-process and points the adapter's channel factory at it. */
    void start() throws IOException {
        server = services(InProcessServerBuilder.forName(name)).build().start();
        LogdConnection.channelFactory = t -> InProcessChannelBuilder.forName(t.address()).build();
    }

    /**
     * Starts on a real Netty server on 127.0.0.1 with the given credentials (in-process transport has
     * no TLS), and gives the adapter its production channel factory.
     */
    void startNetty(io.github.jenkinsrust.shaded.io.grpc.ServerCredentials creds) throws IOException {
        server = services(io.github.jenkinsrust.shaded.io.grpc.netty.shaded.io.grpc.netty.NettyServerBuilder.forAddress(
                new java.net.InetSocketAddress("127.0.0.1", 0), creds)).build().start();
        // The bound address, not "localhost": runners that resolve localhost to ::1 first get
        // "connection refused" instead of the TLS error the test expects. The cert has an IP SAN.
        address = "127.0.0.1:" + server.getPort();
        LogdConnection.channelFactory = LogdConnection.DEFAULT_CHANNEL_FACTORY;
    }

    private <B extends io.github.jenkinsrust.shaded.io.grpc.ServerBuilder<B>> B services(B builder) {
        return builder
                .intercept(new io.github.jenkinsrust.shaded.io.grpc.ServerInterceptor() {
                    @Override
                    public <Q, R> io.github.jenkinsrust.shaded.io.grpc.ServerCall.Listener<Q> interceptCall(io.github.jenkinsrust.shaded.io.grpc.ServerCall<Q, R> call,
                            io.github.jenkinsrust.shaded.io.grpc.Metadata headers, io.github.jenkinsrust.shaded.io.grpc.ServerCallHandler<Q, R> next) {
                        String tp = headers.get(Traceparent.HEADER);
                        traceHeaders.add(call.getMethodDescriptor().getBareMethodName() + " " + (tp == null ? "-" : tp));
                        return next.startCall(call, headers);
                    }
                })
                .addService(this)
                .addService(new HealthGrpc.HealthImplBase() {
                    @Override
                    public void check(HealthCheckRequest req, StreamObserver<HealthCheckResponse> o) {
                        if (unavailable(o)) {
                            return;
                        }
                        if (!req.getService().isEmpty() && !req.getService().equals("jr.logd.v1.LogService")) {
                            o.onError(Status.NOT_FOUND.asRuntimeException());
                            return;
                        }
                        o.onNext(HealthCheckResponse.newBuilder().setStatus(healthStatus).build());
                        o.onCompleted();
                    }
                })
                .addService(new InfoServiceGrpc.InfoServiceImplBase() {
                    @Override
                    public void getInfo(GetInfoRequest req, StreamObserver<GetInfoResponse> o) {
                        if (unavailable(o)) {
                            return;
                        }
                        o.onNext(GetInfoResponse.newBuilder().setService("jr-logd").setVersion("0.0.0-fake")
                                .setGitCommit("unknown").addAllApiPackages(apiPackages).build());
                        o.onCompleted();
                    }
                });
    }

    void stop() {
        if (server != null) {
            server.shutdownNow();
        }
    }

    static String key(BuildRef b) {
        return b.getJob() + "#" + b.getNumber();
    }

    byte[] bytesOf(String job, int number) {
        Log l = logs.get(job + "#" + number);
        if (l == null) {
            return null;
        }
        synchronized (l) {
            return l.bytes.toByteArray();
        }
    }

    private boolean unavailable(StreamObserver<?> o) {
        if (down) {
            o.onError(Status.UNAVAILABLE.withDescription("fake is down").asRuntimeException());
            return true;
        }
        return false;
    }

    @Override
    public void open(OpenRequest req, StreamObserver<OpenResponse> o) {
        if (unavailable(o)) {
            return;
        }
        Log l = logs.computeIfAbsent(key(req.getBuild()), k -> new Log());
        synchronized (l) {
            if (l.closed) {
                o.onError(Status.FAILED_PRECONDITION.withDescription("closed").asRuntimeException());
                return;
            }
            l.token = key(req.getBuild()) + "/" + UUID.randomUUID();
            o.onNext(OpenResponse.newBuilder().setWriteToken(l.token).setLength(l.bytes.size()).setTokenTtlSeconds(600).build());
        }
        o.onCompleted();
    }

    @Override
    public StreamObserver<AppendRequest> append(StreamObserver<AppendResponse> o) {
        appends.incrementAndGet();
        return new StreamObserver<>() {
            Log log;
            final ByteArrayOutputStream pending = new ByteArrayOutputStream();
            boolean failed;

            @Override
            public void onNext(AppendRequest r) {
                if (failed) {
                    return;
                }
                if (down || failAppend) {
                    failed = true;
                    o.onError(Status.UNAVAILABLE.withDescription("fake append failure").asRuntimeException());
                    return;
                }
                if (log == null) {
                    String token = r.getWriteToken();
                    int slash = token.lastIndexOf('/');
                    log = slash < 0 ? null : logs.get(token.substring(0, slash));
                    if (log == null || !token.equals(log.token)) {
                        failed = true;
                        o.onError(Status.UNAUTHENTICATED.asRuntimeException());
                        return;
                    }
                }
                ByteString d = r.getData();
                pending.writeBytes(d.toByteArray());
            }

            @Override
            public void onError(Throwable t) {}

            @Override
            public void onCompleted() {
                if (failed) {
                    return;
                }
                if (log == null) {
                    o.onError(Status.INVALID_ARGUMENT.withDescription("empty stream").asRuntimeException());
                    return;
                }
                long len;
                synchronized (log) {
                    log.bytes.writeBytes(pending.toByteArray());
                    len = log.bytes.size();
                }
                o.onNext(AppendResponse.newBuilder().setLength(len).build());
                o.onCompleted();
            }
        };
    }

    @Override
    public void read(ReadRequest req, StreamObserver<ReadResponse> o) {
        if (unavailable(o)) {
            return;
        }
        reads.incrementAndGet();
        if (readDelayMillis > 0) {
            try {
                Thread.sleep(readDelayMillis);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
        Log l = logs.get(key(req.getBuild()));
        if (l == null) {
            o.onError(Status.NOT_FOUND.asRuntimeException());
            return;
        }
        byte[] all;
        boolean closed;
        synchronized (l) {
            all = l.bytes.toByteArray();
            closed = l.closed;
        }
        if (corruptReads && all.length > 0) {
            all[0] ^= 0x01;
        }
        int from = (int) Math.min(req.getOffset(), all.length);
        int n = (int) Math.min(req.getLimit() == 0 ? 4 << 20 : req.getLimit(), all.length - from);
        o.onNext(ReadResponse.newBuilder().setData(ByteString.copyFrom(all, from, n)).setLength(all.length).setClosed(closed).build());
        o.onCompleted();
    }

    @Override
    public void stat(StatRequest req, StreamObserver<StatResponse> o) {
        if (unavailable(o)) {
            return;
        }
        if (statDelayMillis > 0) {
            try {
                Thread.sleep(statDelayMillis);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
        Log l = logs.get(key(req.getBuild()));
        StatResponse.Builder b = StatResponse.newBuilder();
        if (l != null) {
            synchronized (l) {
                b.setExists(true).setLength(l.bytes.size()).setClosed(l.closed);
            }
        }
        o.onNext(b.build());
        o.onCompleted();
    }

    @Override
    public void close(CloseRequest req, StreamObserver<CloseResponse> o) {
        if (unavailable(o)) {
            return;
        }
        Log l = logs.get(key(req.getBuild()));
        long len = 0;
        if (l != null) {
            synchronized (l) {
                l.closed = true;
                len = l.bytes.size();
            }
        }
        o.onNext(CloseResponse.newBuilder().setLength(len).build());
        o.onCompleted();
    }

    @Override
    public void delete(DeleteRequest req, StreamObserver<DeleteResponse> o) {
        if (unavailable(o)) {
            return;
        }
        logs.remove(key(req.getBuild()));
        o.onNext(DeleteResponse.getDefaultInstance());
        o.onCompleted();
    }
}
