package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.console.AnnotatedLargeText;
import hudson.model.BuildListener;
import hudson.model.TaskListener;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.ReadResponse;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import io.github.jenkinsrust.proto.logd.v1.StatResponse;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.logging.Level;
import java.util.logging.Logger;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;
import org.jenkinsci.plugins.workflow.graph.FlowNode;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.kohsuke.stapler.framework.io.LargeText;

/**
 * Log storage for a finished build in {@link Mode#PRIMARY} whose jr-logd copy was verified
 * byte-identical ({@link VerifiedMarker}). Raw and plain console text is read from jr-logd; on any
 * error the read continues from the stock file at the same offset, which holds the same bytes.
 * HTML rendering, per-step logs and writes go to the stock storage.
 */
final class PrimaryReadStorage implements LogStorage {

    private static final Logger LOGGER = Logger.getLogger(PrimaryReadStorage.class.getName());

    private final LogStorage stock;
    private final File log;
    private final BuildRef build;
    private final VerifiedMarker marker;
    private final LogdConnection conn;

    PrimaryReadStorage(@NonNull File log, @NonNull BuildRef build, @NonNull VerifiedMarker marker,
            @NonNull LogdConnection conn) {
        this.stock = FileLogStorage.forFile(log);
        this.log = log;
        this.build = build;
        this.marker = marker;
        this.conn = conn;
    }

    @NonNull
    @Override
    public BuildListener overallListener() throws IOException, InterruptedException {
        return stock.overallListener();
    }

    @NonNull
    @Override
    public TaskListener nodeListener(@NonNull FlowNode node) throws IOException, InterruptedException {
        return stock.nodeListener(node);
    }

    @NonNull
    @Override
    public AnnotatedLargeText<FlowExecutionOwner.Executable> overallLog(
            @NonNull FlowExecutionOwner.Executable executable, boolean complete) {
        AnnotatedLargeText<FlowExecutionOwner.Executable> stockText = stock.overallLog(executable, complete);
        if (log.length() != marker.length) {
            return stockText; // the stock log changed since verification: trust it
        }
        try {
            StatResponse st = conn.blocking().stat(StatRequest.newBuilder().setBuild(build).build());
            if (!st.getExists() || !st.getClosed() || st.getLength() != marker.length) {
                LOGGER.log(Level.FINE, "jr-logd copy of {0} not usable ({1}); reading stock", new Object[] {build, st});
                ShadowStats.get().readFallbacks.incrementAndGet();
                return stockText;
            }
        } catch (StatusRuntimeException e) {
            LOGGER.log(Level.FINE, "jr-logd Stat failed; reading stock: {0}", e.getStatus());
            ShadowStats.get().readFallbacks.incrementAndGet();
            return stockText;
        }
        return new AnnotatedLargeText<>(new Source(), StandardCharsets.UTF_8, complete, executable) {
            @Override
            public long writeHtmlTo(long start, Writer w) throws IOException {
                // Step boundaries come from the stock index, which jr-logd v1 does not store.
                return stockText.writeHtmlTo(start, w);
            }
        };
    }

    @NonNull
    @Override
    public AnnotatedLargeText<FlowNode> stepLog(@NonNull FlowNode node, boolean complete) {
        return stock.stepLog(node, complete);
    }

    @Deprecated
    @NonNull
    @Override
    public File getLogFile(@NonNull FlowExecutionOwner.Executable executable, boolean complete) {
        return stock.getLogFile(executable, complete);
    }

    private final class Source implements LargeText.Source {
        @Override
        public LargeText.Session open() {
            return new Session();
        }

        @Override
        public long length() {
            return marker.length;
        }

        @Override
        public boolean exists() {
            return true;
        }
    }

    /** Reads pages from jr-logd; switches to the stock file for good after the first error. */
    private final class Session implements LargeText.Session {
        private long pos;
        private byte[] page = new byte[0];
        private long pageStart;
        private RandomAccessFile fallback;

        @Override
        public long skip(long n) {
            long k = Math.max(0, Math.min(n, marker.length - pos));
            pos += k;
            return k;
        }

        @Override
        public int read(byte[] b) throws IOException {
            return read(b, 0, b.length);
        }

        @Override
        public int read(byte[] b, int off, int len) throws IOException {
            if (len == 0) {
                return 0;
            }
            if (pos >= marker.length) {
                return -1;
            }
            if (fallback == null && (pos < pageStart || pos >= pageStart + page.length)) {
                fetch();
            }
            int n;
            if (fallback != null) {
                fallback.seek(pos);
                n = fallback.read(b, off, (int) Math.min(len, marker.length - pos));
            } else {
                int at = (int) (pos - pageStart);
                n = Math.min(len, page.length - at);
                System.arraycopy(page, at, b, off, n);
            }
            if (n > 0) {
                pos += n;
            }
            return n;
        }

        private void fetch() throws IOException {
            try {
                ReadResponse r = conn.blocking().read(ReadRequest.newBuilder()
                        .setBuild(build).setOffset(pos).setLimit(ShadowSession.READ_PAGE_BYTES).build());
                if (r.getData().isEmpty()) {
                    throw new IOException("jr-logd returned no bytes at offset " + pos);
                }
                page = r.getData().toByteArray();
                pageStart = pos;
            } catch (StatusRuntimeException | IOException e) {
                LOGGER.log(Level.WARNING, "jr-logd Read of {0} at offset {1} failed ({2}); continuing from the stock log",
                        new Object[] {build.getJob() + "#" + build.getNumber(), pos, e.toString()});
                ShadowStats.get().readFallbacks.incrementAndGet();
                fallback = new RandomAccessFile(log, "r");
            }
        }

        @Override
        public void close() throws IOException {
            if (fallback != null) {
                fallback.close();
            }
        }
    }
}
