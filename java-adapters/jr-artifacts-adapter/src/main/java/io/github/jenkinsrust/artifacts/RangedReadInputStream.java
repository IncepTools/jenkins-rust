package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.artifacts.v1.ReadRequest;
import io.github.jenkinsrust.proto.artifacts.v1.ReadResponse;
import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import io.github.jenkinsrust.shaded.io.grpc.Context;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.IOException;
import java.io.InputStream;
import java.util.Iterator;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Reads one file from jr-artifacts in windows of up to {@value #WINDOW} bytes: one {@code Read} call
 * per window, each with the configured per-call deadline, fully received before it is handed out. So
 * a slow reader (a browser downloading a large file) never holds a call open past its deadline, and
 * at most one window is in memory. The window is kept as the received protobuf {@link ByteString}s
 * (joined without copying) and copied once, straight into the caller's buffer. {@link #skip} moves
 * the offset without reading, which serves ranged downloads cheaply.
 *
 * <p>Windows end on multiples of {@value #WINDOW} bytes, the service's default chunk size
 * ({@code chunk_bytes}). jr-artifacts fetches and verifies a whole stored chunk for every
 * {@code Read} that touches it, so a window smaller than a chunk, or one that straddles two, makes
 * it do that work more than once. Measured locally: a 32 MiB file took 75 ms in 1 MiB windows and
 * 31 ms in 4 MiB windows (docs/components/artifacts.md, "Read path performance").
 *
 * <p>With a fallback (stage 3), any jr-artifacts error switches to the stock file at the current
 * offset, so the reader gets the same bytes either way. {@code DATA_LOSS} (a stored chunk failed its
 * SHA-256 check) is also reported to the rollback guard.
 */
final class RangedReadInputStream extends InputStream {

    private static final Logger LOGGER = Logger.getLogger(RangedReadInputStream.class.getName());

    /** Most bytes asked for per Read call, and the alignment of windows: the default chunk size. */
    static final int WINDOW = 4 * 1024 * 1024;

    /** Opens the stock file, for the fallback. */
    interface StockOpener {
        @NonNull
        InputStream open() throws IOException;
    }

    private final ArtifactsConnection conn;
    private final BuildKey key;
    private final String path;
    private final long size;
    @CheckForNull
    private final StockOpener fallback;

    private long offset;
    private ByteString buf = ByteString.EMPTY;
    private int pos;
    @CheckForNull
    private InputStream stock;
    private boolean closed;

    /**
     * @param size the file's size as listed by jr-artifacts
     * @param fallback opens the stock file; null to fail instead (stage 2 comparison)
     */
    RangedReadInputStream(@NonNull ArtifactsConnection conn, @NonNull BuildKey key, @NonNull String path, long size,
            @CheckForNull StockOpener fallback) {
        this.conn = conn;
        this.key = key;
        this.path = path;
        this.size = size;
        this.fallback = fallback;
    }

    @Override
    public int read() throws IOException {
        byte[] one = new byte[1];
        int n = read(one, 0, 1);
        return n <= 0 ? -1 : one[0] & 0xff;
    }

    @Override
    public int read(byte[] b, int off, int len) throws IOException {
        if (closed) {
            throw new IOException("stream closed");
        }
        if (len == 0) {
            return 0;
        }
        InputStream s = stock;
        if (s != null) {
            return s.read(b, off, len);
        }
        if (pos >= buf.size()) {
            if (offset >= size) {
                return -1;
            }
            InputStream fallen = fill();
            if (fallen != null) {
                return fallen.read(b, off, len);
            }
        }
        int n = Math.min(len, buf.size() - pos);
        buf.copyTo(b, pos, off, n);
        pos += n;
        return n;
    }

    @Override
    public long skip(long n) throws IOException {
        InputStream s = stock;
        if (s != null) {
            return s.skip(n);
        }
        if (n <= 0) {
            return 0;
        }
        long inBuf = Math.min(n, buf.size() - pos);
        pos += (int) inBuf;
        long rest = Math.min(n - inBuf, size - offset);
        offset += rest;
        return inBuf + rest;
    }

    @Override
    public int available() {
        return stock != null ? 0 : buf.size() - pos;
    }

    @Override
    public void close() throws IOException {
        closed = true;
        InputStream s = stock;
        if (s != null) {
            s.close();
        }
    }

    /** @return null with a new window in {@link #buf}; the stock stream after switching to it */
    @CheckForNull
    private InputStream fill() throws IOException {
        // Up to the next window boundary, so after a skip the windows line up with stored chunks again.
        long limit = Math.min(WINDOW - offset % WINDOW, size - offset);
        ByteString window = ByteString.EMPTY;
        // A cancellable context, so leaving the loop early ends the call at once.
        Context.CancellableContext ctx = Context.current().withCancellation();
        Context previous = ctx.attach();
        try {
            Iterator<ReadResponse> it = conn.blocking(null).read(ReadRequest.newBuilder()
                    .setBuild(key.toProto()).setPath(path).setOffset(offset).setLimit(limit).build());
            while (it.hasNext()) {
                ReadResponse r = it.next();
                if (r.getSize() != size) {
                    throw new IllegalStateException("size changed from " + size + " to " + r.getSize());
                }
                if (r.getOffset() != offset + window.size()) {
                    throw new IllegalStateException("data at offset " + r.getOffset() + ", expected " + (offset + window.size()));
                }
                if (window.size() + r.getData().size() > limit) {
                    throw new IllegalStateException("more data than asked for");
                }
                window = window.concat(r.getData());
            }
            if (window.size() != limit) {
                throw new IllegalStateException(window.size() + " bytes returned at offset " + offset + ", expected " + limit);
            }
        } catch (StatusRuntimeException | IllegalStateException e) {
            return failed(e);
        } finally {
            ctx.detach(previous);
            ctx.cancel(null);
        }
        buf = window;
        pos = 0;
        offset += buf.size();
        return null;
    }

    private InputStream failed(RuntimeException e) throws IOException {
        String what = "read of " + path + " in " + key + " at offset " + offset;
        boolean dataLoss = e instanceof StatusRuntimeException s && s.getStatus().getCode() == Status.Code.DATA_LOSS;
        if (dataLoss) {
            ArtifactsStats.get().readMismatches.incrementAndGet();
            ArtifactsMigrationGuard.get().recordComparedRead(key.toString(), false, "DATA_LOSS on " + what);
        }
        if (fallback == null) {
            throw new IOException("jr-artifacts " + what + " failed: " + e.getMessage(), e);
        }
        LOGGER.log(Level.FINE, "jr-artifacts " + what + " failed; serving the stock file", e);
        ArtifactsStats.get().readFallbacks.incrementAndGet();
        InputStream s = fallback.open();
        try {
            s.skipNBytes(offset);
        } catch (IOException | RuntimeException x) {
            s.close();
            throw x;
        }
        stock = s;
        return s;
    }
}
