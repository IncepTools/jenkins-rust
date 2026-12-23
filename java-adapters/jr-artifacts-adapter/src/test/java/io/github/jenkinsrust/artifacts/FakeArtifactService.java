package io.github.jenkinsrust.artifacts;

import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import io.github.jenkinsrust.common.Traceparent;
import io.github.jenkinsrust.proto.artifacts.v1.ArtifactServiceGrpc;
import io.github.jenkinsrust.proto.artifacts.v1.BeginArchiveRequest;
import io.github.jenkinsrust.proto.artifacts.v1.BeginArchiveResponse;
import io.github.jenkinsrust.proto.artifacts.v1.BuildRef;
import io.github.jenkinsrust.proto.artifacts.v1.CommitRequest;
import io.github.jenkinsrust.proto.artifacts.v1.CommitResponse;
import io.github.jenkinsrust.proto.artifacts.v1.DeleteRequest;
import io.github.jenkinsrust.proto.artifacts.v1.DeleteResponse;
import io.github.jenkinsrust.proto.artifacts.v1.Entry;
import io.github.jenkinsrust.proto.artifacts.v1.EntryKind;
import io.github.jenkinsrust.proto.artifacts.v1.ListRequest;
import io.github.jenkinsrust.proto.artifacts.v1.ListResponse;
import io.github.jenkinsrust.proto.artifacts.v1.ReadRequest;
import io.github.jenkinsrust.proto.artifacts.v1.ReadResponse;
import io.github.jenkinsrust.proto.artifacts.v1.StatRequest;
import io.github.jenkinsrust.proto.artifacts.v1.StatResponse;
import io.github.jenkinsrust.proto.artifacts.v1.UploadRequest;
import io.github.jenkinsrust.proto.artifacts.v1.UploadResponse;
import io.github.jenkinsrust.proto.common.v1.GetInfoRequest;
import io.github.jenkinsrust.proto.common.v1.GetInfoResponse;
import io.github.jenkinsrust.proto.common.v1.InfoServiceGrpc;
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
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.NavigableMap;
import java.util.TreeMap;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.atomic.AtomicInteger;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * In-process stand-in for jr-artifacts that follows the v1 contract closely enough for the adapter
 * (crates/jr-artifacts): HMAC write tokens with the same text format and domain, invisible uploads
 * until Commit, replace-on-commit, implied directories, sorted paged List, windowed Read, Delete.
 */
final class FakeArtifactService extends ArtifactServiceGrpc.ArtifactServiceImplBase {

    private static final byte[] DOMAIN = "jr-artifacts/write-token/v1".getBytes(StandardCharsets.US_ASCII);

    record Stored(byte[] data, byte[] sha256) {}

    static final class Build {
        final NavigableMap<String, Stored> files = new TreeMap<>();
        final Map<String, Map.Entry<String, Stored>> uploads = new ConcurrentHashMap<>();
        boolean committed;
    }

    final Map<String, Build> builds = new ConcurrentHashMap<>();
    final AtomicInteger reads = new AtomicInteger();
    /** {@code [offset, limit]} of every Read call, in order. */
    final List<List<Long>> readRanges = new CopyOnWriteArrayList<>();
    final AtomicInteger uploads = new AtomicInteger();
    final AtomicInteger commits = new AtomicInteger();
    final AtomicInteger deletes = new AtomicInteger();
    final AtomicInteger lists = new AtomicInteger();
    final AtomicInteger stats = new AtomicInteger();
    final List<String> traceHeaders = new CopyOnWriteArrayList<>();
    /** Every call fails with UNAVAILABLE, health included. */
    volatile boolean down;
    /** Upload fails with UNAVAILABLE; everything else works. */
    volatile boolean failUploads;
    /** Read, List and Stat fail with UNAVAILABLE; health still SERVING. */
    volatile boolean failReads;
    /** Read fails with DATA_LOSS. */
    volatile boolean dataLossReads;
    /** Read returns the stored bytes with the first byte changed. */
    volatile boolean corruptReads;
    /** Commit stores each file with its first byte changed (and the matching SHA-256). */
    volatile boolean corruptCommits;
    /** Entries per List page. */
    volatile int pageLimit = 2;
    volatile List<String> apiPackages = List.of("grpc.health.v1", "jr.artifacts.v1", "jr.common.v1");

    final String name = "localhost:jr-artifacts-fake-" + UUID.randomUUID();
    private final byte[] key = new byte[32];
    private Server server;

    FakeArtifactService() {
        new SecureRandom().nextBytes(key);
    }

    void start() throws IOException {
        server = InProcessServerBuilder.forName(name)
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
                        if (!req.getService().isEmpty() && !req.getService().equals("jr.artifacts.v1.ArtifactService")) {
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
                        o.onNext(GetInfoResponse.newBuilder().setService("jr-artifacts").setVersion("0.0.0-fake")
                                .setGitCommit("unknown").addAllApiPackages(apiPackages).build());
                        o.onCompleted();
                    }
                })
                .build().start();
        ArtifactsConnection.channelFactory = t -> InProcessChannelBuilder.forName(t.address()).build();
    }

    void stop() {
        if (server != null) {
            server.shutdownNow();
        }
        ArtifactsConnection.channelFactory = ArtifactsConnection.DEFAULT_CHANNEL_FACTORY;
    }

    static String key(BuildRef b) {
        return b.getJob() + "#" + b.getNumber();
    }

    /** @return the committed bytes of one file, or null */
    byte[] bytesOf(String job, int number, String path) {
        Build b = builds.get(job + "#" + number);
        if (b == null) {
            return null;
        }
        synchronized (b) {
            Stored s = b.files.get(path);
            return s == null ? null : s.data.clone();
        }
    }

    /** @return the committed paths of one build */
    List<String> pathsOf(String job, int number) {
        Build b = builds.get(job + "#" + number);
        if (b == null) {
            return List.of();
        }
        synchronized (b) {
            return List.copyOf(b.files.keySet());
        }
    }

    private boolean unavailable(StreamObserver<?> o) {
        if (down) {
            o.onError(Status.UNAVAILABLE.withDescription("fake is down").asRuntimeException());
            return true;
        }
        return false;
    }

    private boolean readUnavailable(StreamObserver<?> o) {
        if (unavailable(o)) {
            return true;
        }
        if (failReads) {
            o.onError(Status.UNAVAILABLE.withDescription("fake reads fail").asRuntimeException());
            return true;
        }
        return false;
    }

    static boolean validPath(String p) {
        if (p.isEmpty() || p.startsWith("/") || p.endsWith("/") || p.contains("\\") || p.length() > 4096) {
            return false;
        }
        for (String seg : p.split("/", -1)) {
            if (seg.isEmpty() || seg.equals(".") || seg.equals("..")) {
                return false;
            }
        }
        return p.chars().noneMatch(Character::isISOControl);
    }

    private static byte[] sha(byte[] data) {
        try {
            return MessageDigest.getInstance("SHA-256").digest(data);
        } catch (GeneralSecurityException e) {
            throw new IllegalStateException(e);
        }
    }

    // Token: v1.<hex(job)>.<number>.<expiry>.<hex(mac)>, as crates/jr-artifacts/src/token.rs.
    private byte[] mac(String job, long number, long expires) {
        try {
            Mac m = Mac.getInstance("HmacSHA256");
            m.init(new SecretKeySpec(key, "HmacSHA256"));
            byte[] j = job.getBytes(StandardCharsets.UTF_8);
            m.update(DOMAIN);
            m.update(ByteBuffer.allocate(8).putLong(j.length).array());
            m.update(j);
            m.update(ByteBuffer.allocate(8).putLong(number).array());
            m.update(ByteBuffer.allocate(8).putLong(expires).array());
            return m.doFinal();
        } catch (GeneralSecurityException e) {
            throw new IllegalStateException(e);
        }
    }

    private String issue(BuildRef b, long expires) {
        return "v1." + HexFormat.of().formatHex(b.getJob().getBytes(StandardCharsets.UTF_8)) + "." + b.getNumber() + "."
                + expires + "." + HexFormat.of().formatHex(mac(b.getJob(), b.getNumber(), expires));
    }

    /** @return the build key the token is scoped to, or null if it does not verify */
    private String verify(String token) {
        String[] p = token.split("\\.", -1);
        if (p.length != 5 || !p[0].equals("v1")) {
            return null;
        }
        try {
            String job = new String(HexFormat.of().parseHex(p[1]), StandardCharsets.UTF_8);
            long number = Long.parseLong(p[2]);
            long expires = Long.parseLong(p[3]);
            if (!MessageDigest.isEqual(mac(job, number, expires), HexFormat.of().parseHex(p[4]))
                    || System.currentTimeMillis() / 1000 >= expires) {
                return null;
            }
            return job + "#" + number;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    @Override
    public void beginArchive(BeginArchiveRequest req, StreamObserver<BeginArchiveResponse> o) {
        if (unavailable(o)) {
            return;
        }
        if (req.getBuild().getJob().isEmpty()) {
            o.onError(Status.INVALID_ARGUMENT.withDescription("job name is empty").asRuntimeException());
            return;
        }
        long expires = System.currentTimeMillis() / 1000 + 900;
        o.onNext(BeginArchiveResponse.newBuilder().setWriteToken(issue(req.getBuild(), expires)).setTokenTtlSeconds(900)
                .setMaxFileBytes(8L << 30).setMaxUploadMessageBytes(256 * 1024).build());
        o.onCompleted();
    }

    @Override
    public StreamObserver<UploadRequest> upload(StreamObserver<UploadResponse> o) {
        uploads.incrementAndGet();
        return new StreamObserver<>() {
            String build;
            String path;
            final ByteArrayOutputStream data = new ByteArrayOutputStream();
            byte[] expected;
            boolean done;

            private void fail(Status s) {
                if (!done) {
                    done = true;
                    o.onError(s.asRuntimeException());
                }
            }

            @Override
            public void onNext(UploadRequest r) {
                if (done) {
                    return;
                }
                if (down || failUploads) {
                    fail(Status.UNAVAILABLE.withDescription("fake uploads fail"));
                    return;
                }
                switch (r.getMsgCase()) {
                    case HEADER -> {
                        if (build != null) {
                            fail(Status.INVALID_ARGUMENT.withDescription("only the first message is a header"));
                            return;
                        }
                        build = verify(r.getHeader().getWriteToken());
                        if (build == null) {
                            fail(Status.UNAUTHENTICATED.withDescription("bad write token"));
                            return;
                        }
                        path = r.getHeader().getPath();
                        if (!validPath(path)) {
                            fail(Status.INVALID_ARGUMENT.withDescription("bad path"));
                        }
                    }
                    case DATA -> {
                        if (build == null || expected != null) {
                            fail(Status.INVALID_ARGUMENT.withDescription("data out of order"));
                            return;
                        }
                        if (r.getData().size() > 256 * 1024) {
                            fail(Status.RESOURCE_EXHAUSTED.withDescription("message too large"));
                            return;
                        }
                        data.writeBytes(r.getData().toByteArray());
                    }
                    case FINISH -> {
                        if (build == null) {
                            fail(Status.INVALID_ARGUMENT.withDescription("the first message must be a header"));
                            return;
                        }
                        expected = r.getFinish().getSha256().toByteArray();
                    }
                    default -> fail(Status.INVALID_ARGUMENT.withDescription("an Upload message is empty"));
                }
            }

            @Override
            public void onError(Throwable t) {
                done = true;
            }

            @Override
            public void onCompleted() {
                if (done) {
                    return;
                }
                if (build == null) {
                    fail(Status.INVALID_ARGUMENT.withDescription("the first message must be a header"));
                    return;
                }
                byte[] bytes = data.toByteArray();
                byte[] s = sha(bytes);
                if (expected != null && expected.length > 0 && !MessageDigest.isEqual(expected, s)) {
                    fail(Status.INVALID_ARGUMENT.withDescription("SHA-256 does not match"));
                    return;
                }
                String id = UUID.randomUUID().toString().replace("-", "");
                builds.computeIfAbsent(build, k -> new Build()).uploads.put(id, Map.entry(path, new Stored(bytes, s)));
                done = true;
                o.onNext(UploadResponse.newBuilder().setUploadId(id).setSize(bytes.length).setSha256(ByteString.copyFrom(s)).build());
                o.onCompleted();
            }
        };
    }

    @Override
    public void commit(CommitRequest req, StreamObserver<CommitResponse> o) {
        if (unavailable(o)) {
            return;
        }
        commits.incrementAndGet();
        Build b = builds.computeIfAbsent(key(req.getBuild()), k -> new Build());
        long count;
        long total = 0;
        synchronized (b) {
            for (String id : req.getUploadIdsList()) {
                if (!b.uploads.containsKey(id)) {
                    o.onError(Status.FAILED_PRECONDITION.withDescription("unknown upload " + id).asRuntimeException());
                    return;
                }
            }
            for (String id : req.getUploadIdsList()) {
                Map.Entry<String, Stored> u = b.uploads.get(id);
                Stored s = u.getValue();
                if (corruptCommits && s.data.length > 0) {
                    byte[] d = s.data.clone();
                    d[0] ^= 1;
                    s = new Stored(d, sha(d));
                }
                b.files.put(u.getKey(), s);
            }
            b.committed = true;
            count = b.files.size();
            for (Stored s : b.files.values()) {
                total += s.data.length;
            }
        }
        o.onNext(CommitResponse.newBuilder().setFileCount(count).setTotalBytes(total).build());
        o.onCompleted();
    }

    @Override
    public void list(ListRequest req, StreamObserver<ListResponse> o) {
        if (readUnavailable(o)) {
            return;
        }
        lists.incrementAndGet();
        if (!req.getDir().isEmpty() && !validPath(req.getDir())) {
            o.onError(Status.INVALID_ARGUMENT.withDescription("bad dir").asRuntimeException());
            return;
        }
        Build b = builds.get(key(req.getBuild()));
        if (b == null || !b.committed) {
            o.onNext(ListResponse.getDefaultInstance());
            o.onCompleted();
            return;
        }
        String prefix = req.getDir().isEmpty() ? "" : req.getDir() + "/";
        TreeMap<String, Entry> all = new TreeMap<>();
        synchronized (b) {
            for (Map.Entry<String, Stored> e : b.files.tailMap(prefix, true).entrySet()) {
                if (!e.getKey().startsWith(prefix)) {
                    break;
                }
                Entry file = Entry.newBuilder().setKind(EntryKind.ENTRY_KIND_FILE).setSize(e.getValue().data.length)
                        .setSha256(ByteString.copyFrom(e.getValue().sha256)).build();
                if (req.getRecursive()) {
                    all.put(e.getKey(), file.toBuilder().setName(e.getKey()).build());
                } else {
                    String rest = e.getKey().substring(prefix.length());
                    int slash = rest.indexOf('/');
                    if (slash >= 0) {
                        String name = rest.substring(0, slash);
                        all.putIfAbsent(name, Entry.newBuilder().setName(name).setKind(EntryKind.ENTRY_KIND_DIRECTORY).build());
                    } else {
                        all.put(rest, file.toBuilder().setName(rest).build());
                    }
                }
            }
        }
        int limit = req.getLimit() == 0 ? pageLimit : Math.min(req.getLimit(), pageLimit);
        NavigableMap<String, Entry> rest = req.getPageToken().isEmpty() ? all : all.tailMap(req.getPageToken(), false);
        ListResponse.Builder r = ListResponse.newBuilder().setArchived(true);
        String last = null;
        for (Entry e : rest.values()) {
            if (r.getEntriesCount() == limit) {
                r.setNextPageToken(last);
                break;
            }
            r.addEntries(e);
            last = e.getName();
        }
        o.onNext(r.build());
        o.onCompleted();
    }

    @Override
    public void stat(StatRequest req, StreamObserver<StatResponse> o) {
        if (readUnavailable(o)) {
            return;
        }
        stats.incrementAndGet();
        if (!req.getPath().isEmpty() && !validPath(req.getPath())) {
            o.onError(Status.INVALID_ARGUMENT.withDescription("bad path").asRuntimeException());
            return;
        }
        Build b = builds.get(key(req.getBuild()));
        if (b == null || !b.committed) {
            o.onNext(StatResponse.newBuilder().setKind(EntryKind.ENTRY_KIND_NONE).build());
            o.onCompleted();
            return;
        }
        StatResponse.Builder r = StatResponse.newBuilder().setArchived(true).setKind(EntryKind.ENTRY_KIND_NONE);
        synchronized (b) {
            Stored s = req.getPath().isEmpty() ? null : b.files.get(req.getPath());
            String prefix = req.getPath().isEmpty() ? "" : req.getPath() + "/";
            String next = b.files.ceilingKey(prefix);
            if (s != null) {
                r.setKind(EntryKind.ENTRY_KIND_FILE).setSize(s.data.length).setSha256(ByteString.copyFrom(s.sha256));
            } else if (next != null && next.startsWith(prefix)) {
                r.setKind(EntryKind.ENTRY_KIND_DIRECTORY);
            }
        }
        o.onNext(r.build());
        o.onCompleted();
    }

    @Override
    public void read(ReadRequest req, StreamObserver<ReadResponse> o) {
        if (readUnavailable(o)) {
            return;
        }
        reads.incrementAndGet();
        readRanges.add(List.of(req.getOffset(), req.getLimit()));
        if (dataLossReads) {
            o.onError(Status.DATA_LOSS.withDescription("chunk hash mismatch").asRuntimeException());
            return;
        }
        Build b = builds.get(key(req.getBuild()));
        Stored s = null;
        if (b != null) {
            synchronized (b) {
                s = b.files.get(req.getPath());
            }
        }
        if (s == null) {
            o.onError(Status.NOT_FOUND.withDescription("no file").asRuntimeException());
            return;
        }
        byte[] data = s.data;
        if (corruptReads && data.length > 0) {
            data = data.clone();
            data[0] ^= 1;
        }
        if (req.getOffset() > data.length) {
            o.onError(Status.OUT_OF_RANGE.withDescription("offset past the end").asRuntimeException());
            return;
        }
        long end = req.getLimit() == 0 ? data.length : Math.min(data.length, req.getOffset() + req.getLimit());
        int step = 256 * 1024;
        for (long off = req.getOffset(); off < end; off += step) {
            int n = (int) Math.min(step, end - off);
            o.onNext(ReadResponse.newBuilder().setData(ByteString.copyFrom(data, (int) off, n)).setOffset(off).setSize(data.length).build());
        }
        o.onCompleted();
    }

    @Override
    public void delete(DeleteRequest req, StreamObserver<DeleteResponse> o) {
        if (unavailable(o)) {
            return;
        }
        deletes.incrementAndGet();
        builds.remove(key(req.getBuild()));
        o.onNext(DeleteResponse.getDefaultInstance());
        o.onCompleted();
    }
}
