package io.github.jenkinsrust.events;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.model.UnprotectedRootAction;
import hudson.security.csrf.CrumbExclusion;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.Header;
import io.github.jenkinsrust.proto.events.v1.Provider;
import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.TestExtension;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.StaplerResponse2;

/**
 * Forwarding throughput and its guarantees, end to end through a real HTTP endpoint on the
 * Jenkins under test: parallel across repositories, queue order within one, at least once, never
 * acknowledged unless the endpoint accepted it, and rollback by one stage.
 */
@WithJenkins
class EventsForwardingThroughputTest {

    static final String HOOK = "jr-events-throughput-hook";

    /** How long the endpoint takes per request. */
    static volatile long hookDelayMillis;
    /** Delivery ids the endpoint answers 503, with how many 503s are left. */
    static final Map<String, AtomicInteger> FAIL_TIMES = new ConcurrentHashMap<>();
    /** Delivery ids the endpoint answers 403, with how many 403s are left. */
    static final Map<String, AtomicInteger> REJECT_TIMES = new ConcurrentHashMap<>();
    /** Sequences of the requests the endpoint accepted, per repository, in arrival order. */
    static final Map<String, List<Long>> ACCEPTED = new ConcurrentHashMap<>();
    static final AtomicInteger ACTIVE = new AtomicInteger();
    static final AtomicInteger PEAK = new AtomicInteger();

    /** Stands in for an SCM plugin's webhook endpoint that takes a while. */
    @TestExtension
    public static class Hook implements UnprotectedRootAction {
        @Override
        public String getIconFileName() {
            return null;
        }

        @Override
        public String getDisplayName() {
            return null;
        }

        @Override
        public String getUrlName() {
            return HOOK;
        }

        public void doIndex(StaplerRequest2 req, StaplerResponse2 rsp) throws IOException, InterruptedException {
            PEAK.accumulateAndGet(ACTIVE.incrementAndGet(), Math::max);
            try {
                req.getInputStream().readAllBytes();
                if (hookDelayMillis > 0) {
                    Thread.sleep(hookDelayMillis);
                }
                String delivery = String.valueOf(req.getHeader("X-GitHub-Delivery"));
                if (useOne(FAIL_TIMES, delivery)) {
                    rsp.setStatus(503);
                    return;
                }
                if (useOne(REJECT_TIMES, delivery)) {
                    rsp.setStatus(403);
                    return;
                }
                String forwarded = req.getHeader(Providers.FORWARDED_HEADER); // "<sequence>/<attempt>"
                long seq = Long.parseLong(forwarded.substring(0, forwarded.indexOf('/')));
                ACCEPTED.computeIfAbsent(String.valueOf(req.getHeader("X-Test-Repository")),
                        k -> Collections.synchronizedList(new ArrayList<>())).add(seq);
                rsp.setStatus(200);
            } finally {
                ACTIVE.decrementAndGet();
            }
        }

        private static boolean useOne(Map<String, AtomicInteger> m, String delivery) {
            AtomicInteger left = m.get(delivery);
            return left != null && left.getAndDecrement() > 0;
        }
    }

    /** Webhook endpoints are exempt from CSRF crumbs, as real SCM plugin endpoints are. */
    @TestExtension
    public static class HookCrumbExclusion extends CrumbExclusion {
        @Override
        public boolean process(HttpServletRequest req, HttpServletResponse resp, FilterChain chain)
                throws IOException, ServletException {
            String path = req.getPathInfo();
            if (path != null && path.startsWith("/" + HOOK)) {
                chain.doFilter(req, resp);
                return true;
            }
            return false;
        }
    }

    private JenkinsRule j;
    private FakeEventService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeEventService();
        fake.start();
        hookDelayMillis = 0;
        FAIL_TIMES.clear();
        REJECT_TIMES.clear();
        ACCEPTED.clear();
        ACTIVE.set(0);
        PEAK.set(0);
        EventsSubscriber.initialBackoffMillis = 20;
        EventsSubscriber.maxBackoffMillis = 200;
        EventsSubscriber.forwardAttempts = 3;
        EventsSubscriber.forwardRetryMillis = 5;
        EventsMigrationGuard.get().reset();
        EventsStats.get().reset();
    }

    @AfterEach
    void tearDown() {
        JrEventsConfiguration.get().setEnabled(false);
        await("subscriber stopped", () -> !EventsSubscriber.get().isRunning());
        fake.stop();
        EventsConnection.get().close();
        EventsMigrationGuard.get().reset();
        EventsStats.get().reset();
    }

    private void enable(Mode mode, int concurrency) throws Exception {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setForwardBaseUrl(j.getURL().toString());
        cfg.setGithubPath(HOOK + "/");
        cfg.setForwardConcurrency(concurrency);
        cfg.setMode(mode);
        cfg.setEnabled(true);
        EventsConnection.get().probe();
        assertTrue(EventsConnection.get().isUp(), EventsConnection.get().describeHealth());
        await("subscribed", fake::subscribed);
    }

    private static void await(String what, BooleanSupplier cond) {
        long end = System.currentTimeMillis() + 60_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; " + EventsStats.get().describe());
            }
            try {
                Thread.sleep(5);
            } catch (InterruptedException e) {
                throw new AssertionError(e);
            }
        }
    }

    static Event.Builder push(String repo, String delivery) {
        String body = "{\"ref\":\"refs/heads/main\",\"repository\":{\"full_name\":\"" + repo + "\"}}";
        return Event.newBuilder()
                .setProvider(Provider.PROVIDER_GITHUB)
                .setEventType("push")
                .setDeliveryId(delivery)
                .setRepository(repo)
                .setGitRef("refs/heads/main")
                .addHeaders(Header.newBuilder().setName("Content-Type").setValue("application/json"))
                .addHeaders(Header.newBuilder().setName("X-GitHub-Event").setValue("push"))
                .addHeaders(Header.newBuilder().setName("X-GitHub-Delivery").setValue(delivery))
                .addHeaders(Header.newBuilder().setName("X-Test-Repository").setValue(repo))
                .setPayload(ByteString.copyFrom(body, StandardCharsets.UTF_8));
    }

    /**
     * Regression test for the serial forwarder (2026-12-20 comparison, B6: 27–32 events/s). With
     * an endpoint that takes 50 ms, 160 events took at least 8 s one at a time. Eight forwarders
     * need about 1 s.
     */
    @Test
    void forwardsEventsOfDifferentRepositoriesInParallel() throws Exception {
        hookDelayMillis = 50;
        enable(Mode.DELIVER, 8);
        long t0 = System.nanoTime();
        List<Long> seqs = new ArrayList<>();
        for (int i = 0; i < 160; i++) {
            seqs.add(fake.add(push("owner/repo-" + (i % 40), "p" + i)));
        }
        await("all acknowledged", () -> fake.acked().containsAll(seqs));
        long millis = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - t0);
        assertTrue(millis < 5_000, "160 events took " + millis + " ms; one at a time they take at least 8,000 ms");
        assertTrue(PEAK.get() > 1 && PEAK.get() <= 8, "peak concurrent forwards " + PEAK.get());
        assertEquals(160, EventsStats.get().forwarded.get());
        assertEquals(160, EventsStats.get().acked.get());
    }

    @Test
    void concurrencyOneForwardsOneAtATime() throws Exception {
        hookDelayMillis = 5;
        enable(Mode.DELIVER, 1);
        List<Long> seqs = new ArrayList<>();
        for (int i = 0; i < 20; i++) {
            seqs.add(fake.add(push("owner/repo-" + i, "s" + i)));
        }
        await("all acknowledged", () -> fake.acked().containsAll(seqs));
        assertEquals(1, PEAK.get());
        assertEquals(seqs, fake.acked(), "one forwarder: acknowledged in queue order");
    }

    /** Events of one repository reach the endpoint in queue order, whatever the others do. */
    @Test
    void keepsQueueOrderWithinEachRepository() throws Exception {
        enable(Mode.DELIVER, 8);
        Map<String, List<Long>> expected = new HashMap<>();
        List<Long> all = new ArrayList<>();
        for (int i = 0; i < 400; i++) {
            String repo = "owner/repo-" + (i * 7 % 6);
            long seq = fake.add(push(repo, "o" + i));
            expected.computeIfAbsent(repo, k -> new ArrayList<>()).add(seq);
            all.add(seq);
        }
        await("all acknowledged", () -> fake.acked().containsAll(all));
        assertEquals(expected, ACCEPTED);
    }

    /**
     * At least once: an event the endpoint fails is not acknowledged, jr-events sends it again, and
     * the later events of its repository wait for it, so they still arrive in order. Other
     * repositories are not lost either. Every acknowledged event was accepted by the endpoint.
     */
    @Test
    void failedEventIsRedeliveredAndItsRepositoryKeepsItsOrder() throws Exception {
        JrEventsConfiguration.get().setAutoRollback(false);
        EventsSubscriber.forwardAttempts = 1;
        enable(Mode.DELIVER, 4);
        FAIL_TIMES.put("r-a-2", new AtomicInteger(2)); // the third event of repository a fails twice
        Map<String, List<Long>> expected = new HashMap<>();
        List<Long> all = new ArrayList<>();
        for (int i = 0; i < 8; i++) {
            for (String repo : new String[] {"a", "b", "c"}) {
                long seq = fake.add(push(repo, "r-" + repo + "-" + i));
                expected.computeIfAbsent(repo, k -> new ArrayList<>()).add(seq);
                all.add(seq);
            }
        }
        await("all acknowledged", () -> fake.acked().containsAll(all));
        long failed = expected.get("a").get(2);
        assertTrue(fake.attempts(failed) >= 3, "sent again by jr-events: " + fake.attempts(failed));
        assertTrue(EventsStats.get().forwardFailures.get() >= 2);

        // Accepted deliveries, repeats of redelivered events removed, are in queue order.
        for (Map.Entry<String, List<Long>> e : expected.entrySet()) {
            List<Long> firstArrivals = new ArrayList<>(new LinkedHashSet<>(ACCEPTED.get(e.getKey())));
            assertEquals(e.getValue(), firstArrivals, "repository " + e.getKey());
        }
        // Nothing reached the endpoint for repository a after the failed event before it was accepted.
        List<Long> a = ACCEPTED.get("a");
        assertTrue(a.indexOf(failed) < a.indexOf(expected.get("a").get(3)), a.toString());
        // Never acknowledged without being accepted.
        Set<Long> accepted = ConcurrentHashMap.newKeySet();
        ACCEPTED.values().forEach(accepted::addAll);
        assertTrue(accepted.containsAll(fake.acked()), "acknowledged but never accepted");
        assertNull(JrEventsConfiguration.get().getRolledBackTo(), "auto rollback off");
    }

    /**
     * Rejections that were in flight together count against the stage that produced them: the
     * first drops NATIVE to DELIVER, the others no longer count, so the adapter does not fall
     * through to OBSERVE. Each event is rejected once, so in DELIVER all of them are accepted.
     */
    @Test
    void rejectionsInFlightTogetherRollBackOneStage() throws Exception {
        hookDelayMillis = 300;
        EventsSubscriber.forwardAttempts = 1;
        enable(Mode.NATIVE, 8); // no native factory here: NATIVE forwards every event
        List<Long> seqs = new ArrayList<>();
        for (int i = 0; i < 8; i++) {
            REJECT_TIMES.put("x" + i, new AtomicInteger(1));
            seqs.add(fake.add(push("owner/repo-" + i, "x" + i)));
        }
        await("delivered after the rollback", () -> fake.acked().containsAll(seqs));
        assertEquals(Mode.DELIVER, JrEventsConfiguration.get().getRolledBackTo(),
                JrEventsConfiguration.get().getRollbackReason());
        assertEquals(Mode.DELIVER, JrEventsConfiguration.get().getEffectiveMode());
        assertTrue(EventsStats.get().rejected.get() > 1, "rejections were in flight together: "
                + EventsStats.get().describe());
    }
}
