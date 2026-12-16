package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.console.AnnotatedLargeText;
import hudson.model.BuildListener;
import hudson.model.TaskListener;
import java.io.File;
import java.io.IOException;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;
import org.jenkinsci.plugins.workflow.graph.FlowNode;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;

/**
 * Log storage for a running build in {@link Mode#SHADOW} or {@link Mode#PRIMARY}: the stock
 * {@link FileLogStorage} does all the work and is what every reader sees; listeners also copy
 * their bytes to a {@link ShadowSession}.
 */
final class TeeLogStorage implements LogStorage {

    private final LogStorage stock;
    private final ShadowSession session;

    TeeLogStorage(@NonNull File log, @NonNull ShadowSession session) {
        // The same file and instance LogStorage.of uses when no factory claims the build.
        this.stock = FileLogStorage.forFile(log);
        this.session = session;
    }

    @NonNull
    @Override
    public BuildListener overallListener() throws IOException, InterruptedException {
        return LogStorage.wrapWithRemoteAutoFlushingListener(
                new TeeOutputStream(stock.overallListener(), session, true));
    }

    @NonNull
    @Override
    public TaskListener nodeListener(@NonNull FlowNode node) throws IOException, InterruptedException {
        return LogStorage.wrapWithRemoteAutoFlushingListener(
                new TeeOutputStream(stock.nodeListener(node), session, false));
    }

    @NonNull
    @Override
    public AnnotatedLargeText<FlowExecutionOwner.Executable> overallLog(
            @NonNull FlowExecutionOwner.Executable build, boolean complete) {
        return stock.overallLog(build, complete);
    }

    @NonNull
    @Override
    public AnnotatedLargeText<FlowNode> stepLog(@NonNull FlowNode node, boolean complete) {
        return stock.stepLog(node, complete);
    }

    @Deprecated
    @NonNull
    @Override
    public File getLogFile(@NonNull FlowExecutionOwner.Executable build, boolean complete) {
        return stock.getLogFile(build, complete);
    }
}
