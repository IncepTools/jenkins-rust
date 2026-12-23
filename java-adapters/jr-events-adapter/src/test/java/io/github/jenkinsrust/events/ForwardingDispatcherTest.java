package io.github.jenkinsrust.events;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.Provider;
import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import org.junit.jupiter.api.Test;

/** The forwarder pool without Jenkins: parallelism, order per repository, Ack rules, failure, bounds. */
class ForwardingDispatcherTest {

    private static Event event(long seq, String repo) {
        return Event.newBuilder().setSequence(seq).setProvider(Provider.PROVIDER_GITHUB).setRepository(repo)
                .setPayload(ByteString.copyFromUtf8("{}")).build();
    }

    /** Records Acks, in call order; optionally slow or failing. */
    private static final class Acks implements ForwardingDispatcher.Acker {
        final List<List<Long>> calls = Collections.synchronizedList(new ArrayList<>());
        final Set<Long> acked = ConcurrentHashMap.newKeySet();
        volatile long delayMillis;
        volatile boolean fail;

        @Override
        public boolean ack(List<Long> sequences) {
            sleep(delayMillis);
            calls.add(List.copyOf(sequences));
            if (fail) {
                return false;
            }
            acked.addAll(sequences);
            return true;
        }
    }

    private static void sleep(long millis) {
        if (millis <= 0) {
            return;
        }
        try {
            Thread.sleep(millis);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private static void await(String what, BooleanSupplier cond) {
        long end = System.currentTimeMillis() + 30_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what);
            }
            sleep(2);
        }
    }

    /**
     * The serial forwarder took one event at a time. With a 100 ms endpoint, 40 events of 40
     * repositories took 4 s; eight workers need about 0.5 s.
     */
    @Test
    void eventsOfDifferentRepositoriesRunInParallel() throws Exception {
        Acks acks = new Acks();
        AtomicInteger now = new AtomicInteger();
        AtomicInteger peak = new AtomicInteger();
        ForwardingDispatcher d = new ForwardingDispatcher(8, Long.MAX_VALUE, e -> {
            peak.accumulateAndGet(now.incrementAndGet(), Math::max);
            Thread.sleep(100);
            now.decrementAndGet();
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        long t0 = System.nanoTime();
        for (int i = 1; i <= 40; i++) {
            assertTrue(d.submit(event(i, "owner/repo-" + i)));
        }
        await("all acked", () -> acks.acked.size() == 40);
        long millis = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - t0);
        assertTrue(d.finish(false, 5_000));
        assertTrue(millis < 2_000, "40 events took " + millis + " ms; one at a time takes 4,000 ms");
        assertEquals(8, peak.get(), "never more than the configured workers at once");
    }

    @Test
    void eventsOfOneRepositoryRunOneAtATimeInQueueOrder() throws Exception {
        Acks acks = new Acks();
        Map<String, List<Long>> seen = new ConcurrentHashMap<>();
        Map<String, AtomicInteger> active = new ConcurrentHashMap<>();
        AtomicBoolean overlap = new AtomicBoolean();
        ForwardingDispatcher d = new ForwardingDispatcher(8, Long.MAX_VALUE, e -> {
            AtomicInteger a = active.computeIfAbsent(e.getRepository(), k -> new AtomicInteger());
            if (a.incrementAndGet() > 1) {
                overlap.set(true);
            }
            seen.computeIfAbsent(e.getRepository(), k -> Collections.synchronizedList(new ArrayList<>()))
                    .add(e.getSequence());
            Thread.sleep(e.getSequence() % 3);
            a.decrementAndGet();
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        Map<String, List<Long>> expected = new HashMap<>();
        for (int i = 1; i <= 600; i++) {
            String repo = "owner/repo-" + (i * 7 % 5);
            expected.computeIfAbsent(repo, k -> new ArrayList<>()).add((long) i);
            assertTrue(d.submit(event(i, repo)));
        }
        await("all acked", () -> acks.acked.size() == 600);
        assertTrue(d.finish(false, 5_000));
        assertFalse(overlap.get(), "two events of one repository ran at the same time");
        assertEquals(expected, seen);
    }

    @Test
    void theNextEventOfARepositoryWaitsForTheAckOfTheEarlierOne() throws Exception {
        Acks acks = new Acks();
        acks.delayMillis = 200;
        List<String> log = Collections.synchronizedList(new ArrayList<>());
        ForwardingDispatcher d = new ForwardingDispatcher(4, Long.MAX_VALUE, e -> {
            log.add("handle " + e.getSequence() + " after acks " + acks.acked);
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        d.submit(event(1, "a"));
        d.submit(event(2, "a"));
        await("both acked", () -> acks.acked.size() == 2);
        assertTrue(d.finish(false, 5_000));
        assertEquals(List.of("handle 1 after acks []", "handle 2 after acks [1]"), log);
    }

    /** Events without a repository keep their order among themselves (one lane per provider). */
    @Test
    void eventsWithoutRepositoryShareOneLane() {
        Event a = event(1, "");
        Event b = event(2, "").toBuilder().setProvider(Provider.PROVIDER_GITLAB).build();
        assertEquals(ForwardingDispatcher.keyOf(a), ForwardingDispatcher.keyOf(event(3, "")));
        assertFalse(ForwardingDispatcher.keyOf(a).equals(ForwardingDispatcher.keyOf(b)));
        assertFalse(ForwardingDispatcher.keyOf(event(4, "x/y")).equals(ForwardingDispatcher.keyOf(a)));
    }

    @Test
    void acksAreBatchedWhileOneIsRunning() throws Exception {
        Acks acks = new Acks();
        acks.delayMillis = 20;
        ForwardingDispatcher d = new ForwardingDispatcher(8, Long.MAX_VALUE,
                e -> ForwardingDispatcher.Outcome.ACK, acks, () -> {}, "test");
        for (int i = 1; i <= 200; i++) {
            d.submit(event(i, "owner/repo-" + i));
        }
        await("all acked", () -> acks.acked.size() == 200);
        assertTrue(d.finish(false, 5_000));
        assertTrue(acks.calls.size() < 50, acks.calls.size() + " Ack calls for 200 events");
        int total = 0;
        for (List<Long> call : acks.calls) {
            total += call.size();
        }
        assertEquals(200, total, "each event acknowledged once");
    }

    /**
     * At least once, and never acknowledged unless handled: a failed event and every later event
     * of its repository stay unacknowledged; events of other repositories already running finish
     * and are acknowledged; nothing new starts.
     */
    @Test
    void aFailureStopsItsRepositoryAndLeavesLaterEventsUnacknowledged() throws Exception {
        Acks acks = new Acks();
        CountDownLatch otherStarted = new CountDownLatch(1);
        CountDownLatch release = new CountDownLatch(1);
        Set<Long> handled = ConcurrentHashMap.newKeySet();
        AtomicInteger failures = new AtomicInteger();
        ForwardingDispatcher d = new ForwardingDispatcher(2, Long.MAX_VALUE, e -> {
            handled.add(e.getSequence());
            if (e.getSequence() == 1) {
                otherStarted.await();
                return ForwardingDispatcher.Outcome.FAIL;
            }
            if (e.getSequence() == 2) {
                otherStarted.countDown();
                release.await();
            }
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, failures::incrementAndGet, "test");
        d.submit(event(1, "a"));
        d.submit(event(2, "b"));
        d.submit(event(3, "a"));
        d.submit(event(4, "c"));
        await("failed", d::failed);
        assertFalse(d.submit(event(5, "d")), "a failed dispatcher takes no more events");
        release.countDown();
        assertTrue(d.finish(false, 5_000));
        assertEquals(1, failures.get());
        assertEquals(Set.of(2L), acks.acked, "only the event that was running elsewhere is acknowledged");
        assertFalse(handled.contains(3L), "the next event of the failed repository never ran");
        assertFalse(handled.contains(5L));
    }

    @Test
    void aFailedAckStopsTheDispatcher() throws Exception {
        Acks acks = new Acks();
        acks.fail = true;
        AtomicInteger failures = new AtomicInteger();
        Set<Long> handled = ConcurrentHashMap.newKeySet();
        ForwardingDispatcher d = new ForwardingDispatcher(1, Long.MAX_VALUE, e -> {
            handled.add(e.getSequence());
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, failures::incrementAndGet, "test");
        d.submit(event(1, "a"));
        d.submit(event(2, "a"));
        await("failed", d::failed);
        assertTrue(d.finish(false, 5_000));
        assertEquals(1, failures.get());
        assertEquals(Set.of(1L), handled, "the next event of the repository waits for a successful Ack");
        assertTrue(acks.acked.isEmpty());
    }

    @Test
    void heldEventsAreNotAcknowledgedAndDoNotBlockTheirRepository() throws Exception {
        Acks acks = new Acks();
        ForwardingDispatcher d = new ForwardingDispatcher(2, Long.MAX_VALUE,
                e -> e.getSequence() == 1 ? ForwardingDispatcher.Outcome.CONTINUE : ForwardingDispatcher.Outcome.ACK,
                acks, () -> {}, "test");
        d.submit(event(1, "a"));
        d.submit(event(2, "a"));
        await("second acked", () -> acks.acked.contains(2L));
        assertTrue(d.finish(false, 5_000));
        assertEquals(Set.of(2L), acks.acked);
    }

    @Test
    void submitBlocksWhileThePayloadBudgetIsUsed() throws Exception {
        Acks acks = new Acks();
        CountDownLatch release = new CountDownLatch(1);
        ForwardingDispatcher d = new ForwardingDispatcher(4, 3, e -> {
            release.await();
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        assertTrue(d.submit(event(1, "a")), "one event is always admitted"); // 2 bytes
        AtomicBoolean second = new AtomicBoolean();
        Thread t = new Thread(() -> {
            try {
                second.set(d.submit(event(2, "b")));
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        });
        t.start();
        t.join(300);
        assertTrue(t.isAlive(), "4 bytes would exceed the 3-byte budget: submit waits");
        release.countDown();
        t.join(5_000);
        assertTrue(second.get());
        await("both acked", () -> acks.acked.size() == 2);
        assertTrue(d.finish(false, 5_000));
    }

    @Test
    void finishDropsEventsNotStartedAndWaitsForRunningOnes() throws Exception {
        Acks acks = new Acks();
        CountDownLatch started = new CountDownLatch(1);
        Set<Long> handled = ConcurrentHashMap.newKeySet();
        ForwardingDispatcher d = new ForwardingDispatcher(1, Long.MAX_VALUE, e -> {
            handled.add(e.getSequence());
            started.countDown();
            Thread.sleep(200);
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        d.submit(event(1, "a"));
        d.submit(event(2, "b"));
        started.await();
        assertTrue(d.finish(false, 5_000));
        assertEquals(Set.of(1L), handled);
        assertEquals(Set.of(1L), acks.acked, "the running event finished and was acknowledged before finish returned");
    }

    @Test
    void finishWithInterruptStopsRunningForwards() throws Exception {
        Acks acks = new Acks();
        CountDownLatch started = new CountDownLatch(1);
        ForwardingDispatcher d = new ForwardingDispatcher(1, Long.MAX_VALUE, e -> {
            started.countDown();
            Thread.sleep(60_000);
            return ForwardingDispatcher.Outcome.ACK;
        }, acks, () -> {}, "test");
        d.submit(event(1, "a"));
        started.await();
        long t0 = System.nanoTime();
        assertTrue(d.finish(true, 5_000));
        assertTrue(TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - t0) < 5_000);
        assertTrue(acks.acked.isEmpty(), "interrupted: not acknowledged");
    }
}
