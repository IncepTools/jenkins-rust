package io.github.jenkinsrust.artifacts;

import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.artifacts.v1.ArtifactServiceGrpc;
import io.github.jenkinsrust.proto.artifacts.v1.UploadFinish;
import io.github.jenkinsrust.proto.artifacts.v1.UploadHeader;
import io.github.jenkinsrust.proto.artifacts.v1.UploadRequest;
import io.github.jenkinsrust.proto.artifacts.v1.UploadResponse;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.shaded.io.grpc.stub.ClientCallStreamObserver;
import io.github.jenkinsrust.shaded.io.grpc.stub.ClientResponseObserver;
import java.io.IOException;
import java.io.InputStream;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/**
 * Sends one file to jr-artifacts in one {@code Upload} stream: a header with the write token and
 * the path, data messages, and a finish message with the SHA-256 computed while sending (the
 * service checks it). Respects gRPC flow control, so at most a few messages are buffered: a large
 * file is never held in memory.
 *
 * <p>Uses only the write token, never the adapter's control-plane identity for anything else, so
 * the same code can later run on an agent (see docs/components/artifacts.md, "Where uploads run").
 */
final class Uploader {

    /** Largest data message sent, whatever the service allows (its default is also 1 MiB). */
    static final int MAX_CHUNK = 1024 * 1024;

    /** What the service stored. */
    record Uploaded(@NonNull String uploadId, long size, @NonNull String sha256) {}

    private Uploader() {}

    /** Wakes the sending thread when gRPC can take more messages, or the call ended. */
    private static final class Signal {
        private long fired;

        synchronized void fire() {
            fired++;
            notifyAll();
        }

        synchronized void await(long millis) throws InterruptedException {
            long seen = fired;
            long end = System.currentTimeMillis() + millis;
            while (fired == seen) {
                long left = end - System.currentTimeMillis();
                if (left <= 0) {
                    return;
                }
                wait(left);
            }
        }
    }

    /**
     * @param stub a fresh stub carrying the transfer deadline
     * @param token the write token from BeginArchive; never logged
     * @param path the file's path in the archive
     * @param in the file's bytes; read to the end, not closed
     * @param chunk largest data message, from BeginArchive
     * @param timeoutMillis how long to wait for flow control and the response
     * @return what the service stored, checked against what was sent
     * @throws IOException if the stream could not be read or the service stored something else
     * @throws StatusRuntimeException if the service refused the upload
     * @throws InterruptedException if interrupted
     */
    static @NonNull Uploaded upload(@NonNull ArtifactServiceGrpc.ArtifactServiceStub stub, @NonNull String token,
            @NonNull String path, @NonNull InputStream in, int chunk, long timeoutMillis)
            throws IOException, InterruptedException {
        int size = Math.max(1, Math.min(chunk, MAX_CHUNK));
        long deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMillis);
        CompletableFuture<UploadResponse> result = new CompletableFuture<>();
        Signal ready = new Signal();
        ClientResponseObserver<UploadRequest, UploadResponse> observer = new ClientResponseObserver<>() {
            @Override
            public void beforeStart(ClientCallStreamObserver<UploadRequest> requests) {
                requests.setOnReadyHandler(ready::fire);
            }

            @Override
            public void onNext(UploadResponse r) {
                result.complete(r);
            }

            @Override
            public void onError(Throwable t) {
                result.completeExceptionally(t);
                ready.fire();
            }

            @Override
            public void onCompleted() {
                result.completeExceptionally(Status.INTERNAL.withDescription("Upload ended without a response").asRuntimeException());
            }
        };
        ClientCallStreamObserver<UploadRequest> requests = (ClientCallStreamObserver<UploadRequest>) stub.upload(observer);
        MessageDigest md = FileDigest.newSha256();
        long total = 0;
        try {
            requests.onNext(UploadRequest.newBuilder()
                    .setHeader(UploadHeader.newBuilder().setWriteToken(token).setPath(path)).build());
            byte[] buf = new byte[size];
            int n;
            while ((n = in.readNBytes(buf, 0, size)) > 0) {
                md.update(buf, 0, n);
                total += n;
                awaitReady(requests, result, ready, deadline);
                requests.onNext(UploadRequest.newBuilder().setData(ByteString.copyFrom(buf, 0, n)).build());
            }
            byte[] sha = md.digest();
            awaitReady(requests, result, ready, deadline);
            requests.onNext(UploadRequest.newBuilder().setFinish(UploadFinish.newBuilder().setSha256(ByteString.copyFrom(sha))).build());
            requests.onCompleted();
            UploadResponse r = await(result, deadline);
            String sent = HexFormat.of().formatHex(sha);
            String stored = HexFormat.of().formatHex(r.getSha256().toByteArray());
            if (r.getSize() != total || !Arrays.equals(sha, r.getSha256().toByteArray())) {
                throw new IOException("jr-artifacts stored " + r.getSize() + " bytes (SHA-256 " + stored + ") for " + path
                        + ", but " + total + " bytes (SHA-256 " + sent + ") were sent");
            }
            return new Uploaded(r.getUploadId(), total, sent);
        } catch (IOException | RuntimeException | InterruptedException e) {
            requests.cancel("upload abandoned", e);
            throw e;
        }
    }

    private static void awaitReady(ClientCallStreamObserver<UploadRequest> requests, CompletableFuture<UploadResponse> result,
            Signal ready, long deadline) throws InterruptedException, IOException {
        while (!requests.isReady() && !result.isDone()) {
            long left = deadline - System.nanoTime();
            if (left <= 0) {
                throw new IOException("Upload stream not ready before the transfer deadline");
            }
            // A short wait also covers a ready signal that arrived just before this wait.
            ready.await(Math.max(1, Math.min(TimeUnit.NANOSECONDS.toMillis(left), 100)));
        }
        if (result.isDone()) {
            await(result, deadline); // the service ended the stream early: throws its error
            throw new IOException("jr-artifacts answered before the upload was complete");
        }
    }

    private static UploadResponse await(CompletableFuture<UploadResponse> result, long deadline)
            throws InterruptedException, IOException {
        try {
            return result.get(Math.max(0, deadline - System.nanoTime()), TimeUnit.NANOSECONDS);
        } catch (ExecutionException e) {
            Throwable c = e.getCause();
            if (c instanceof StatusRuntimeException s) {
                throw s;
            }
            if (c instanceof io.github.jenkinsrust.shaded.io.grpc.StatusException s) {
                throw s.getStatus().asRuntimeException();
            }
            throw new IOException("Upload failed", c);
        } catch (TimeoutException e) {
            throw new IOException("no Upload response before the transfer deadline", e);
        }
    }
}
