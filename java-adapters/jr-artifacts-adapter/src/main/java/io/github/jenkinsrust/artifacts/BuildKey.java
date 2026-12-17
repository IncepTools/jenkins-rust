package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Run;
import io.github.jenkinsrust.proto.artifacts.v1.BuildRef;
import java.io.Serializable;

/**
 * The build a copy is stored under in jr-artifacts: the job's full name and the build number at
 * the time the first copy started (recorded in {@link CopyState}).
 *
 * @param job the job's full name, for example {@code folder/my-job}
 * @param number the build number
 */
record BuildKey(@NonNull String job, long number) implements Serializable {

    static @NonNull BuildKey of(@NonNull Run<?, ?> run) {
        return new BuildKey(run.getParent().getFullName(), run.getNumber());
    }

    static @NonNull BuildKey of(@NonNull CopyState s) {
        return new BuildKey(s.job, s.number);
    }

    @NonNull
    BuildRef toProto() {
        return BuildRef.newBuilder().setJob(job).setNumber(number).build();
    }

    @Override
    public String toString() {
        return job + " #" + number;
    }
}
