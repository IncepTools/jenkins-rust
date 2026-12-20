package io.github.jenkinsrust.common;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.Test;

/**
 * The service-independent pieces, without Jenkins. The jr-logd adapter's tests cover them
 * end to end (channels, TLS, health, tracing, rollback) against a fake service.
 */
class CommonAdapterTest {

    enum Stage { LOW, MID, HIGH }

    @Test
    void ladder() {
        assertNull(MigrationLadder.lower(Stage.LOW));
        assertEquals(Stage.LOW, MigrationLadder.lower(Stage.MID));
        assertEquals(Stage.MID, MigrationLadder.lower(Stage.HIGH));
        assertEquals(Stage.HIGH, MigrationLadder.effective(Stage.HIGH, null));
        assertEquals(Stage.MID, MigrationLadder.effective(Stage.HIGH, Stage.MID));
        // A rollback stage at or above the configured one is not in force.
        assertEquals(Stage.LOW, MigrationLadder.effective(Stage.LOW, Stage.MID));
        assertNull(MigrationLadder.rollbackInForce(Stage.MID, Stage.MID));
        assertEquals(Stage.LOW, MigrationLadder.rollbackInForce(Stage.MID, Stage.LOW));
    }

    /** A policy over {@link Stage} that records the rollbacks. */
    static final class TestPolicy implements RollbackGuard.Policy {
        Stage stage = Stage.HIGH;
        double mismatch;
        double incomplete = 1.0;
        int min = 4;
        boolean auto = true;
        final List<String> rollbacks = new ArrayList<>();
        String problem;
        final StringBuilder restarts = new StringBuilder();

        @Override
        public String serviceProblem() {
            return problem;
        }

        @Override
        public void restartServiceWindows(boolean afterRollback) {
            restarts.append(afterRollback ? 'R' : 'r');
            problem = null;
        }

        @Override
        public double mismatchThresholdPercent() {
            return mismatch;
        }

        @Override
        public double incompleteThresholdPercent() {
            return incomplete;
        }

        @Override
        public int minOutcomesForRates() {
            return min;
        }

        @Override
        public boolean autoRollback() {
            return auto;
        }

        @Override
        public boolean rollBackOneStage(String why) {
            Stage to = MigrationLadder.lower(stage);
            if (to == null) {
                return false;
            }
            rollbacks.add(stage + "->" + to + ": " + why);
            stage = to;
            return true;
        }
    }

    @Test
    void anyMismatchDropsOneStageAndStartsANewWindow() {
        TestPolicy p = new TestPolicy();
        RollbackGuard g = new RollbackGuard(p);
        g.recordMatch();
        g.recordMatch();
        assertNull(g.getThresholdProblem());
        g.recordMismatch("copy of j#1 differs");
        assertEquals(Stage.MID, p.stage);
        assertEquals(1, p.rollbacks.size());
        assertTrue(p.rollbacks.get(0).contains("mismatch rate 33.33 % (1 of 3) is above 0.00 %"), p.rollbacks.get(0));
        assertTrue(g.getLastProblem().endsWith("; last event: copy of j#1 differs"), g.getLastProblem());
        // New window: the old mismatch no longer counts.
        assertNull(g.getThresholdProblem());
        g.recordComparedRead(true, "unused");
        assertEquals(Stage.MID, p.stage);
        g.recordComparedRead(false, "compared read of j#2 differs");
        g.recordMismatch("copy of j#3 differs");
        assertEquals(Stage.LOW, p.stage);
        // At the lowest stage the problem stays visible and the counters are kept.
        g.recordMismatch("copy of j#4 differs");
        assertEquals(Stage.LOW, p.stage);
        assertTrue(g.getThresholdProblem() != null);
        g.reset();
        assertNull(g.getThresholdProblem());
        assertNull(g.getLastProblem());
    }

    @Test
    void incompleteRateNeedsEnoughOutcomesAndAutoRollbackCanBeOff() {
        TestPolicy p = new TestPolicy();
        p.auto = false;
        RollbackGuard g = new RollbackGuard(p);
        g.recordIncomplete("copy of j#1 was abandoned");
        g.recordMatch();
        g.recordMatch();
        assertNull(g.getThresholdProblem(), "3 outcomes, 4 needed");
        g.recordMatch();
        assertEquals("incomplete copy rate 25.00 % (1 of 4) is above 1.00 %", g.getThresholdProblem());
        assertEquals(Stage.HIGH, p.stage);
        assertTrue(p.rollbacks.isEmpty());
    }

    @Test
    void loopbackAndPlaintextRule() {
        assertTrue(GrpcChannels.isLoopback("localhost:7411"));
        assertTrue(GrpcChannels.isLoopback("[::1]:7411"));
        assertTrue(GrpcChannels.isLoopback("dns:///127.0.0.1:7411"));
        assertFalse(GrpcChannels.isLoopback("service.example.internal:7411"));
        assertFalse(GrpcChannels.isLoopback("localhost.example.internal:7411"));
        StatusRuntimeException e = assertThrows(StatusRuntimeException.class, () -> GrpcChannels.resolve(
                new ChannelSettings("service.example.internal:7411", false, "", "", false)));
        assertTrue(GrpcChannels.describe(e, false, "jr-test").startsWith(GrpcChannels.CONFIG_PROBLEM + "plaintext to"));
        StatusRuntimeException down = Status.UNAVAILABLE.asRuntimeException();
        assertTrue(GrpcChannels.describe(down, false, "jr-test").startsWith("jr-test not reachable: "));
        assertTrue(GrpcChannels.describe(down, false, "jr-test").endsWith("(if jr-test has a [tls] table, turn TLS on here)"));
        assertEquals("plaintext", new ChannelSettings("a", false, "", "x", false).describe());
        assertEquals("TLS, client certificate 'x'", new ChannelSettings("a", true, "", "x", false).describe());
    }

    @Test
    void traceparentFormat() {
        assertTrue(Traceparent.isValid("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"));
        assertFalse(Traceparent.isValid("00-00000000000000000000000000000000-b7ad6b7169203331-01"));
        assertFalse(Traceparent.isValid(null));
    }
}
