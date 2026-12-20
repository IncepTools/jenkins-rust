package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.console.AnnotatedLargeText;
import hudson.model.BuildListener;
import hudson.model.TaskListener;
import hudson.util.DaemonThreadFactory;
import hudson.util.NamingThreadFactory;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.ReadResponse;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.util.Arrays;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadLocalRandom;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;
import java.util.logging.Logger;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;
import org.jenkinsci.plugins.workflow.graph.FlowNode;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;

/**
 * Stage 2 ({@link Mode#VERIFY}) storage for a finished, verified build: everything is served by
 * the stock storage, and each overall-log read also schedules a background comparison of one
 * range (the whole log if it is at most 64 KiB) with jr-logd. The comparison never delays or
 * changes what the user gets; when the queue is full it is skipped.
 */
final class VerifyingReadStorage implements LogStorage {

    private static final Logger LOGGER = Logger.getLogger(VerifyingReadStorage.class.getName());
    static final int SAMPLE_BYTES = 64 * 1024;

    private static final ThreadPoolExecutor COMPARE = new ThreadPoolExecutor(1, 1, 60, TimeUnit.SECONDS,
            new ArrayBlockingQueue<>(32), new NamingThreadFactory(new DaemonThreadFactory(), "jr-logd compare"),
            new ThreadPoolExecutor.DiscardPolicy());

    private final LogStorage stock;
    private final File log;
    private final BuildRef build;
    private final VerifiedMarker marker;
    private final LogdConnection conn;

    VerifyingReadStorage(@NonNull File log, @NonNull BuildRef build, @NonNull VerifiedMarker marker,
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
        COMPARE.execute(this::compareSample);
        return stock.overallLog(executable, complete);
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

    private void compareSample() {
        String name = build.getJob() + "#" + build.getNumber();
        long length = log.length();
        if (length != marker.length) {
            return; // the stock log changed since verification; nothing to compare against
        }
        int n = (int) Math.min(SAMPLE_BYTES, length);
        long offset = length <= SAMPLE_BYTES ? 0 : ThreadLocalRandom.current().nextLong(length - n + 1);
        byte[] expected = new byte[n];
        try (RandomAccessFile f = new RandomAccessFile(log, "r")) {
            f.seek(offset);
            f.readFully(expected);
        } catch (IOException e) {
            LOGGER.log(Level.FINE, "stock read for comparison failed", e);
            return;
        }
        ByteArrayOutputStream actual = new ByteArrayOutputStream(n);
        try {
            while (actual.size() < n) {
                ReadResponse r = conn.blocking().read(ReadRequest.newBuilder().setBuild(build)
                        .setOffset(offset + actual.size()).setLimit(n - actual.size()).build());
                if (r.getData().isEmpty()) {
                    break;
                }
                r.getData().writeTo(actual);
            }
        } catch (StatusRuntimeException | IOException e) {
            // Not a comparison: the service was not reachable. Counted by the error paths, not here.
            LOGGER.log(Level.FINE, "jr-logd Read for comparison of {0} failed: {1}", new Object[] {name, e});
            return;
        }
        boolean equal = Arrays.equals(expected, actual.toByteArray());
        if (!equal) {
            LOGGER.log(Level.WARNING, "jr-logd compared read MISMATCH for {0} at offset {1}, {2} bytes",
                    new Object[] {name, offset, n});
        }
        // The guard first, so a counter seen by others implies the rollback rule already ran.
        MigrationGuard.get().recordComparedRead(name, equal);
        if (!equal) {
            ShadowStats.get().readMismatches.incrementAndGet();
        }
        ShadowStats.get().comparedReads.incrementAndGet();
    }
}
