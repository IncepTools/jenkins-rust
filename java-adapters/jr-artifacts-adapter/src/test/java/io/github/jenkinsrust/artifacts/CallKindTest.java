package io.github.jenkinsrust.artifacts;

import static org.junit.jupiter.api.Assertions.assertEquals;

import io.github.jenkinsrust.common.CallKind;
import io.github.jenkinsrust.proto.artifacts.v1.ArtifactServiceGrpc;
import org.junit.jupiter.api.Test;

/**
 * How the p99 rollback trigger judges each jr-artifacts call (docs/10-migration-plan.md §10.3).
 * {@code Read} streams up to 4 MiB, so timing it as a 10 ms control call would roll the adapter
 * back under ordinary downloads; it is a bulk read, timed to its first message.
 */
class CallKindTest {

    private final ArtifactsConnection conn = new ArtifactsConnection();

    @Test
    void readIsBulk() {
        assertEquals(CallKind.BULK, conn.callKind(ArtifactServiceGrpc.getReadMethod()));
    }

    @Test
    void uploadStreamIsUntimed() {
        assertEquals(CallKind.UNTIMED, conn.callKind(ArtifactServiceGrpc.getUploadMethod()));
    }

    @Test
    void unaryCallsAreControl() {
        assertEquals(CallKind.CONTROL, conn.callKind(ArtifactServiceGrpc.getBeginArchiveMethod()));
        assertEquals(CallKind.CONTROL, conn.callKind(ArtifactServiceGrpc.getCommitMethod()));
        assertEquals(CallKind.CONTROL, conn.callKind(ArtifactServiceGrpc.getListMethod()));
        assertEquals(CallKind.CONTROL, conn.callKind(ArtifactServiceGrpc.getStatMethod()));
        assertEquals(CallKind.CONTROL, conn.callKind(ArtifactServiceGrpc.getDeleteMethod()));
    }
}
