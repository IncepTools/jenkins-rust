package io.github.jenkinsrust.common;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.jenkinsrust.shaded.io.grpc.Status;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Test;

/**
 * The window maths of the service rollback triggers (docs/10-migration-plan.md §10.3), with an
 * injected clock and without Jenkins.
 */
class ServiceTriggerWindowTest {

    private static final long SEC = TimeUnit.SECONDS.toNanos(1);
    private static final long MS = TimeUnit.MILLISECONDS.toNanos(1);

    /** A clock that only moves when the test moves it. Starts at an odd, negative value on purpose. */
    static final class FakeClock {
        long now = -7 * SEC - 123;

        long get() {
            return now;
        }

        void advance(long nanos) {
            now += nanos;
        }
    }

    /** The §10.3 defaults: 1 % over 5 min, p99 above 2 × 5 ms over 15 min, 100 calls. */
    private static ServiceCallMonitor.Settings defaults() {
        return new ServiceCallMonitor.Settings(1.0, 5, 5, 2.0, 15, 100);
    }

    private static ServiceCallMonitor.Settings withMinCalls(int min) {
        return new ServiceCallMonitor.Settings(1.0, 5, 5, 2.0, 15, min);
    }

    // --- SlidingWindowCounter ---

    @Test
    void counterRejectsAWindowShorterThanItsBuckets() {
        assertThrows(IllegalArgumentException.class, () -> new SlidingWindowCounter(10, 0));
        assertThrows(IllegalArgumentException.class, () -> new SlidingWindowCounter(5, 10));
    }

    @Test
    void counterCountsWithinTheWindowAndDropsWholeBuckets() {
        // 60 s window in 6 buckets of 10 s.
        SlidingWindowCounter w = new SlidingWindowCounter(60 * SEC, 6);
        assertEquals(10 * SEC, w.bucketNanos());
        assertEquals(new SlidingWindowCounter.Counts(0, 0), w.counts(0));
        w.record(0, false);
        w.record(5 * SEC, true);
        w.record(15 * SEC, false);
        assertEquals(new SlidingWindowCounter.Counts(3, 1), w.counts(15 * SEC));
        // At 59.999 s the bucket [0, 10) is still the oldest of six.
        assertEquals(new SlidingWindowCounter.Counts(3, 1), w.counts(60 * SEC - 1));
        // At 60 s it drops out, whole: both of its samples, also the one recorded at 5 s.
        assertEquals(new SlidingWindowCounter.Counts(1, 0), w.counts(60 * SEC));
        assertEquals(new SlidingWindowCounter.Counts(0, 0), w.counts(70 * SEC));
    }

    @Test
    void counterReusesASlotOnlyForANewerBucket() {
        SlidingWindowCounter w = new SlidingWindowCounter(60 * SEC, 6);
        w.record(0, true);
        // 60 s later the same slot holds a new bucket; the old count is gone, not added.
        w.record(60 * SEC, false);
        assertEquals(new SlidingWindowCounter.Counts(1, 0), w.counts(60 * SEC));
    }

    @Test
    void counterSurvivesClockJumps() {
        SlidingWindowCounter w = new SlidingWindowCounter(60 * SEC, 6);
        w.record(100 * SEC, true);
        // Backwards: the sample goes in the latest bucket seen, never over a newer one.
        w.record(10 * SEC, false);
        assertEquals(new SlidingWindowCounter.Counts(2, 1), w.counts(100 * SEC));
        assertEquals(new SlidingWindowCounter.Counts(2, 1), w.counts(0), "earlier time reads the latest window");
        // Forward by more than the window: everything old falls out.
        assertEquals(new SlidingWindowCounter.Counts(0, 0), w.counts(10_000 * SEC));
        w.record(10_000 * SEC, true);
        assertEquals(new SlidingWindowCounter.Counts(1, 1), w.counts(10_000 * SEC));
        w.clear();
        assertEquals(new SlidingWindowCounter.Counts(0, 0), w.counts(10_000 * SEC));
    }

    @Test
    void counterMemoryIsFixedWhateverTheRate() {
        SlidingWindowCounter w = new SlidingWindowCounter(60 * SEC, 6);
        for (long i = 0; i < 1_000_000; i++) {
            w.record(i * 1_000, i % 1000 == 0);
        }
        assertEquals(new SlidingWindowCounter.Counts(1_000_000, 1000), w.counts(SEC));
    }

    // --- ServiceCallMonitor: error rate ---

    @Test
    void errorRateNeedsTheMinimumNumberOfCalls() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        for (int i = 0; i < 98; i++) {
            m.recordCall(s, false, null, false, 0);
        }
        m.recordCall(s, true, "Read: UNAVAILABLE", false, 0);
        assertNull(m.problem(s, "jr-test"), "99 calls, 100 needed");
        m.recordCall(s, false, null, false, 0);
        // 1 of 100 is 1 %: not above 1 %.
        assertNull(m.problem(s, "jr-test"));
        m.recordCall(s, true, "Stat: DEADLINE_EXCEEDED", false, 0);
        // 2 of 101 is 1.98 %.
        assertEquals("service error rate 1.98 % (2 of 101 calls in the last 5 min) is above 1.00 %; "
                + "last error: Stat: DEADLINE_EXCEEDED", m.problem(s, "jr-test"));
    }

    @Test
    void oneFailureAmongFewCallsDoesNotRollBack() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        m.recordCall(s, false, null, false, 0);
        m.recordCall(s, true, "Open: UNAVAILABLE", false, 0);
        m.recordCall(s, false, null, false, 0);
        assertNull(m.problem(s, "jr-test"), "50 % of 3 calls is not evidence");
        c.advance(10 * TimeUnit.MINUTES.toNanos(1));
        assertNull(m.problem(s, "jr-test"));
    }

    @Test
    void errorsAgeOutOfTheWindow() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = withMinCalls(10);
        for (int i = 0; i < 10; i++) {
            m.recordCall(s, i < 5, "Ack: INTERNAL", false, 0);
        }
        assertNotNull(m.problem(s, "jr-test"));
        // 5 min later the bucket with those calls is out of the window.
        c.advance(TimeUnit.MINUTES.toNanos(5));
        assertNull(m.problem(s, "jr-test"));
    }

    @Test
    void aServiceThatIsDownRollsBackOnProbesAlone() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        // One probe every 30 s, every one failing: far fewer than 100 calls.
        for (int i = 0; i < 10; i++) {
            m.recordProbe(s, false, "jr-test not reachable: UNAVAILABLE");
            assertNull(m.problem(s, "jr-test"), "not yet a whole window at probe " + i);
            c.advance(30 * SEC);
        }
        // The first failure is now 5 min old and nothing succeeded since.
        m.recordProbe(s, false, "jr-test not reachable: UNAVAILABLE");
        String p = m.problem(s, "jr-test");
        assertNotNull(p);
        assertTrue(p.startsWith("service error rate 100 % over the last 5 min: jr-test failed every call"), p);
        assertTrue(p.endsWith("last error: jr-test not reachable: UNAVAILABLE"), p);
    }

    @Test
    void oneSuccessBreaksTheDownStreak() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        for (int i = 0; i < 9; i++) {
            m.recordProbe(s, false, "down");
            c.advance(30 * SEC);
        }
        m.recordProbe(s, true, null);
        c.advance(30 * SEC);
        m.recordProbe(s, false, "down");
        assertNull(m.problem(s, "jr-test"), "the streak started again 0 s ago");
    }

    @Test
    void aGapLongerThanTheWindowRestartsTheDownStreak() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        m.recordProbe(s, false, "down");
        // The adapter made no call for an hour (for example it was off), then one call fails.
        c.advance(TimeUnit.HOURS.toNanos(1));
        m.recordProbe(s, false, "down");
        assertNull(m.problem(s, "jr-test"), "one failure after a gap is not a whole window of failures");
    }

    @Test
    void aClockThatGoesBackwardsNeitherTripsNorLosesTheStreak() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        m.recordProbe(s, false, "down");
        c.advance(4 * TimeUnit.MINUTES.toNanos(1));
        m.recordProbe(s, false, "down");
        c.advance(-TimeUnit.HOURS.toNanos(1));
        m.recordProbe(s, false, "down");
        assertNull(m.problem(s, "jr-test"), "time is held at the latest value: still 4 min");
        c.advance(TimeUnit.HOURS.toNanos(1) + TimeUnit.MINUTES.toNanos(1));
        m.recordProbe(s, false, "down");
        assertNotNull(m.problem(s, "jr-test"), "5 min of failures by the latest clock");
    }

    // --- p99 latency ---

    @Test
    void p99IsAboveTheLimitExactlyWhenMoreThanOnePercentIsSlower() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults(); // limit 10 ms
        for (int i = 0; i < 199; i++) {
            m.recordCall(s, false, null, true, MS);
        }
        // Exactly at the limit is not slower than the limit.
        m.recordCall(s, false, null, true, 10 * MS);
        m.recordCall(s, false, null, true, 11 * MS);
        m.recordCall(s, false, null, true, 11 * MS);
        // 2 of 202: nearest-rank p99 is rank 200, a 10 ms call: not above.
        assertNull(m.problem(s, "jr-test"));
        m.recordCall(s, false, null, true, 50 * MS);
        // 3 of 203: rank 201 is 11 ms.
        assertEquals("p99 latency is above 10 ms (2 × the 5 ms budget): 3 of 203 calls (1.48 %) in the last "
                + "15 min took longer", m.problem(s, "jr-test"));
    }

    @Test
    void latencyCountsOnlyTimedAnsweredCallsAndNeedsTheMinimum() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        for (int i = 0; i < 99; i++) {
            m.recordCall(s, false, null, true, 100 * MS);
        }
        // Streams and failed calls are not latency samples.
        m.recordCall(s, false, null, false, 100 * MS);
        assertNull(m.problem(s, "jr-test"), "99 samples, 100 needed");
        m.recordCall(s, false, null, true, 100 * MS);
        assertTrue(m.problem(s, "jr-test").startsWith("p99 latency is above 10 ms"));
        // Over 15 min, not 5: still there after 10 min, gone after 15.
        c.advance(TimeUnit.MINUTES.toNanos(10));
        assertNotNull(m.problem(s, "jr-test"));
        c.advance(TimeUnit.MINUTES.toNanos(5));
        assertNull(m.problem(s, "jr-test"));
    }

    @Test
    void aChangedWindowStartsAgain() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = withMinCalls(2);
        m.recordCall(s, true, "x", false, 0);
        m.recordCall(s, true, "x", false, 0);
        assertNotNull(m.problem(s, "jr-test"));
        ServiceCallMonitor.Settings longer = new ServiceCallMonitor.Settings(1.0, 10, 5, 2.0, 15, 2);
        assertNull(m.problem(longer, "jr-test"));
    }

    // --- version mismatch and restarts ---

    @Test
    void versionMismatchFromTheProbeOrAnUnimplementedCall() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = defaults();
        m.setProbeVersionProblem("jr-test is not compatible with this adapter: needs jr.test.v1");
        assertEquals("version mismatch between adapter and service: jr-test is not compatible with this "
                + "adapter: needs jr.test.v1", m.problem(s, "jr-test"));
        m.setProbeVersionProblem(null);
        assertNull(m.problem(s, "jr-test"));
        m.recordUnimplemented("jr-test does not implement jr.test.v1.Svc/New (older than the adapter)");
        assertTrue(m.problem(s, "jr-test").startsWith("version mismatch between adapter and service: jr-test does"));
        // An UNIMPLEMENTED answer counts for one error window.
        c.advance(TimeUnit.MINUTES.toNanos(5) + 1);
        assertNull(m.problem(s, "jr-test"));
    }

    @Test
    void afterARollbackEachTriggerNeedsAFullWindowOfNewEvidence() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = withMinCalls(10);
        m.setProbeVersionProblem("incompatible");
        for (int i = 0; i < 10; i++) {
            m.recordCall(s, true, "x", false, 0);
        }
        assertNotNull(m.problem(s, "jr-test"));
        m.restart(true, s);
        assertNull(m.problem(s, "jr-test"), "held off right after the rollback");
        for (int i = 0; i < 10; i++) {
            m.recordCall(s, true, "x", false, 0);
        }
        c.advance(TimeUnit.MINUTES.toNanos(5) - 1);
        assertNull(m.problem(s, "jr-test"), "still within the hold-off");
        c.advance(1);
        // The version problem is still there and the hold-off is over.
        assertTrue(m.problem(s, "jr-test").startsWith("version mismatch"));
    }

    @Test
    void aResetJudgesAtOnceButOnNewEvidence() {
        FakeClock c = new FakeClock();
        ServiceCallMonitor m = new ServiceCallMonitor(c::get);
        ServiceCallMonitor.Settings s = withMinCalls(2);
        m.recordCall(s, true, "x", false, 0);
        m.recordCall(s, true, "x", false, 0);
        assertNotNull(m.problem(s, "jr-test"));
        m.restart(false, s);
        assertNull(m.problem(s, "jr-test"), "the old calls are forgotten");
        m.recordCall(s, true, "x", false, 0);
        m.recordCall(s, true, "x", false, 0);
        assertNotNull(m.problem(s, "jr-test"), "no hold-off after a reset");
        assertEquals("2 of 2 calls failed in the last 5 min; 0 of 0 timed calls took longer than 10 ms in the "
                + "last 15 min", m.describe(s));
    }

    @Test
    void statusCodesThatCountAsServiceErrors() {
        assertTrue(ServiceConnection.isServiceError(Status.Code.UNAVAILABLE));
        assertTrue(ServiceConnection.isServiceError(Status.Code.DEADLINE_EXCEEDED));
        assertTrue(ServiceConnection.isServiceError(Status.Code.UNIMPLEMENTED));
        assertTrue(ServiceConnection.isServiceError(Status.Code.DATA_LOSS));
        assertFalse(ServiceConnection.isServiceError(Status.Code.OK));
        assertFalse(ServiceConnection.isServiceError(Status.Code.NOT_FOUND));
        assertFalse(ServiceConnection.isServiceError(Status.Code.FAILED_PRECONDITION));
        assertFalse(ServiceConnection.isServiceError(Status.Code.CANCELLED));
        assertFalse(ServiceConnection.isServiceError(Status.Code.OUT_OF_RANGE));
    }

    // --- RollbackGuard with a service trigger ---

    @Test
    void aServiceProblemDropsOneStageAndRestartsTheWindows() {
        CommonAdapterTest.TestPolicy p = new CommonAdapterTest.TestPolicy();
        RollbackGuard g = new RollbackGuard(p);
        assertNull(g.getThresholdProblem());
        p.problem = "service error rate 100 % over the last 5 min";
        assertEquals(p.problem, g.getThresholdProblem());
        g.checkServiceTriggers();
        assertEquals(CommonAdapterTest.Stage.MID, p.stage);
        assertTrue(p.rollbacks.get(0).endsWith(": service error rate 100 % over the last 5 min"), p.rollbacks.get(0));
        assertEquals("R", p.restarts.toString());
        // No new evidence: no further drop, and nothing moves the stage up.
        g.checkServiceTriggers();
        assertEquals(CommonAdapterTest.Stage.MID, p.stage);
        g.reset();
        assertEquals("Rr", p.restarts.toString());
        assertEquals(CommonAdapterTest.Stage.MID, p.stage);
    }

    @Test
    void aServiceProblemWithAutoRollbackOffIsOnlyReported() {
        CommonAdapterTest.TestPolicy p = new CommonAdapterTest.TestPolicy();
        p.problem = "version mismatch between adapter and service: x";
        p.auto = false;
        RollbackGuard g = new RollbackGuard(p);
        g.checkServiceTriggers();
        assertEquals(CommonAdapterTest.Stage.HIGH, p.stage);
        assertEquals("version mismatch between adapter and service: x", g.getLastProblem());
    }
}
