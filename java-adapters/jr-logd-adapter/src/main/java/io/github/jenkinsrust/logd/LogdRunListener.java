package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.model.Run;
import hudson.model.listeners.RunListener;
import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.DeleteRequest;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.util.Timer;
import org.jenkinsci.plugins.workflow.flow.FlowExecutionOwner;

/**
 * Forgets per-build state when a build is finalized, and deletes the jr-logd copy when Jenkins
 * deletes a build (build discarder). The delete runs on a timer thread, never under a Jenkins lock.
 */
@Extension
public class LogdRunListener extends RunListener<Run<?, ?>> {

    private static final Logger LOGGER = Logger.getLogger(LogdRunListener.class.getName());

    @Override
    public void onFinalized(Run<?, ?> run) {
        LogdLogStorageFactory.get().forget(run);
    }

    @Override
    public void onDeleted(@NonNull Run<?, ?> run) {
        LogdLogStorageFactory.get().forget(run);
        if (!(run instanceof FlowExecutionOwner.Executable) || !JrLogdConfiguration.get().isActive()) {
            return;
        }
        BuildRef ref = BuildRef.newBuilder().setJob(run.getParent().getFullName()).setNumber(run.getNumber()).build();
        Timer.get().submit(() -> {
            try {
                LogdConnection.get().blocking().delete(DeleteRequest.newBuilder().setBuild(ref).build());
            } catch (StatusRuntimeException e) {
                LOGGER.log(Level.WARNING, "jr-logd Delete of {0}#{1} failed: {2}",
                        new Object[] {ref.getJob(), ref.getNumber(), e.getStatus()});
            }
        });
    }
}
