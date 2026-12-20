package io.github.jenkinsrust.events;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.cloudbees.plugins.credentials.CredentialsScope;
import com.cloudbees.plugins.credentials.SystemCredentialsProvider;
import io.github.jenkinsrust.shaded.com.google.protobuf.ByteString;
import hudson.ExtensionList;
import hudson.model.UnprotectedRootAction;
import hudson.security.csrf.CrumbExclusion;
import hudson.util.PluginServletFilter;
import hudson.util.Secret;
import io.github.jenkinsrust.common.ServiceHealth;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.GetStatusRequest;
import io.github.jenkinsrust.proto.events.v1.Header;
import io.github.jenkinsrust.proto.events.v1.Provider;
import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.TestExtension;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.StaplerResponse2;

@WithJenkins
class EventsAdapterTest {

    static final String HOOK = "jr-events-test-hook";

    /** What the test endpoint received. */
    record Received(byte[] body, Map<String, String> headers) {
        String header(String name) {
            return headers.get(name.toLowerCase(java.util.Locale.ROOT));
        }
    }

    static final List<Received> RECEIVED = Collections.synchronizedList(new ArrayList<>());
    static volatile int hookStatus = 200;
    /** Answers 503 this many times before {@link #hookStatus}. */
    static final AtomicInteger HOOK_FAILURES = new AtomicInteger();

    /** Stands in for an SCM plugin's webhook endpoint. */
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

        public void doIndex(StaplerRequest2 req, StaplerResponse2 rsp) throws IOException {
            byte[] body = req.getInputStream().readAllBytes();
            Map<String, String> headers = new TreeMap<>();
            for (String n : Collections.list(req.getHeaderNames())) {
                headers.put(n.toLowerCase(java.util.Locale.ROOT), req.getHeader(n));
            }
            RECEIVED.add(new Received(body, headers));
            int status = HOOK_FAILURES.getAndUpdate(n -> Math.max(0, n - 1)) > 0 ? 503 : hookStatus;
            rsp.setStatus(status);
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
        RECEIVED.clear();
        hookStatus = 200;
        HOOK_FAILURES.set(0);
        EventsSubscriber.initialBackoffMillis = 20;
        EventsSubscriber.maxBackoffMillis = 200;
        EventsSubscriber.forwardAttempts = 3;
        EventsSubscriber.forwardRetryMillis = 5;
        ObservationLedger.matchWindowMillis = 5 * 60 * 1000L;
        EventsMigrationGuard.get().reset();
        EventsStats.get().reset();
        ObservationLedger.get().reset();
    }

    @AfterEach
    void tearDown() {
        JrEventsConfiguration.get().setEnabled(false);
        await("subscriber stopped", () -> !EventsSubscriber.get().isRunning());
        fake.stop();
        EventsConnection.get().close();
        EventsMigrationGuard.get().reset();
        EventsStats.get().reset();
        ObservationLedger.get().reset();
    }

    private void enable(Mode mode) throws Exception {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setForwardBaseUrl(j.getURL().toString());
        cfg.setGithubPath(HOOK + "/");
        cfg.setMode(mode);
        cfg.setEnabled(true);
        EventsConnection.get().probe();
        assertTrue(EventsConnection.get().isUp(), EventsConnection.get().describeHealth());
        await("subscribed", fake::subscribed);
    }

    private static void await(String what, BooleanSupplier cond) {
        long end = System.currentTimeMillis() + 30_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; " + EventsStats.get().describe());
            }
            try {
                Thread.sleep(20);
            } catch (InterruptedException e) {
                throw new AssertionError(e);
            }
        }
    }

    private static Event.Builder github(String delivery, boolean observeOnly, String body) {
        return Event.newBuilder()
                .setProvider(Provider.PROVIDER_GITHUB)
                .setEventType("push")
                .setDeliveryId(delivery)
                .setRepository("owner/repo")
                .setGitRef("refs/heads/main")
                .addHeaders(Header.newBuilder().setName("Content-Type").setValue("application/json"))
                .addHeaders(Header.newBuilder().setName("X-GitHub-Event").setValue("push"))
                .addHeaders(Header.newBuilder().setName("X-GitHub-Delivery").setValue(delivery))
                .addHeaders(Header.newBuilder().setName("X-Hub-Signature-256").setValue("sha256=test-signature-" + delivery))
                .setPayload(ByteString.copyFrom(body, StandardCharsets.UTF_8))
                .setObserveOnly(observeOnly);
    }

    /** A webhook sent by the provider straight to the stock endpoint (not through jr-events). */
    private int stockPost(String delivery) throws Exception {
        HttpRequest req = HttpRequest.newBuilder(URI.create(j.getURL() + HOOK + "/"))
                .header("X-GitHub-Event", "push")
                .header("X-GitHub-Delivery", delivery)
                .POST(HttpRequest.BodyPublishers.ofString("{\"stock\":true}"))
                .build();
        return HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build().send(req, HttpResponse.BodyHandlers.discarding()).statusCode();
    }

    private static EventsMigrationMonitor monitor() {
        return ExtensionList.lookupSingleton(EventsMigrationMonitor.class);
    }

    // ---------------------------------------------------------------- off by default

    @Test
    void offByDefaultChangesNothing() throws Exception {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        assertFalse(cfg.isEnabled());
        assertEquals(Mode.OBSERVE, cfg.getMode());
        assertFalse(EventsSubscriber.get().isRunning());
        assertFalse(PluginServletFilter.hasFilter(StockWebhookFilter.INSTANCE), "no servlet filter while off");

        // Configured paths alone change nothing while disabled.
        cfg.setAddress(fake.name);
        cfg.setGithubPath(HOOK);
        fake.add(github("d0", true, "{}"));
        assertEquals(200, stockPost("d0"));
        EventsStatusPoller.poll();
        Thread.sleep(200);
        assertEquals(0, fake.calls.get(), "no call to jr-events while off");
        assertEquals(1, RECEIVED.size());
        assertEquals(0, EventsStats.get().stockArrivals.get());
        assertFalse(EventsSubscriber.get().isRunning());
        assertFalse(monitor().isActivated());
        assertTrue(EventsConnection.get().describeHealth().startsWith(ServiceHealth.UNKNOWN.name()));
    }

    // ---------------------------------------------------------------- observe

    @Test
    void observeComparesWithStockAndNeverForwards() throws Exception {
        enable(Mode.OBSERVE);
        assertTrue(PluginServletFilter.hasFilter(StockWebhookFilter.INSTANCE));
        assertEquals(JrEventsConfiguration.DEFAULT_MAX_IN_FLIGHT, fake.lastMaxInFlight);

        // The provider calls the stock endpoint and jr-events (mirror): one match.
        assertEquals(200, stockPost("d1"));
        long s1 = fake.add(github("d1", true, "{\"n\":1}"));
        await("acked", () -> fake.acked().contains(s1));
        assertEquals(1, ObservationLedger.get().counts().matched());
        assertEquals(1, RECEIVED.size(), "only the stock delivery reached the endpoint");
        assertNull(RECEIVED.get(0).header(Providers.FORWARDED_HEADER));
        assertFalse(monitor().isActivated());

        // Seen by jr-events only: after the window it is a discrepancy, shown by the monitor.
        ObservationLedger.matchWindowMillis = 1;
        long s2 = fake.add(github("d2", true, "{\"n\":2}"));
        await("acked", () -> fake.acked().contains(s2));
        Thread.sleep(5);
        EventsStatusPoller.poll();
        assertEquals(1, ObservationLedger.get().counts().onlyJrEvents());
        assertTrue(monitor().isActivated());
        assertEquals(Mode.OBSERVE, JrEventsConfiguration.get().getEffectiveMode(), "no lower stage");
        assertNull(JrEventsConfiguration.get().getRolledBackTo());
        assertEquals(1, RECEIVED.size(), "observe never forwards");
        assertTrue(EventsStatusPoller.lastStatus().contains("subscriber connected"), EventsStatusPoller.lastStatus());

        monitor().reset();
        assertFalse(monitor().isActivated());
    }

    @Test
    void observeHoldsEventsMeantForDeliveryUntilDeliver() throws Exception {
        enable(Mode.OBSERVE);
        long s = fake.add(github("h1", false, "{\"held\":true}"));
        await("held", () -> EventsStats.get().heldCount() == 1);
        Thread.sleep(100);
        assertTrue(fake.queued(s), "held, not acknowledged");
        assertTrue(RECEIVED.isEmpty(), "never forwarded in observe");
        assertTrue(monitor().isActivated());
        assertTrue(monitor().getHeldProblem().contains("deliver mode"), monitor().getHeldProblem());

        JrEventsConfiguration.get().setMode(Mode.DELIVER);
        await("forwarded", () -> fake.acked().contains(s));
        assertEquals(1, RECEIVED.size());
        assertEquals(0, EventsStats.get().heldCount());
    }

    // ---------------------------------------------------------------- deliver

    @Test
    void deliverForwardsInOrderByteForByte() throws Exception {
        enable(Mode.DELIVER);
        String body = "{\"ref\":\"refs/heads/main\",\"after\":\"abc\",\"unicode\":\"é中\"}";
        long a = fake.add(github("f1", false, body));
        long b = fake.add(github("f2", false, "{\"n\":2}"));
        long c = fake.add(github("f3", true, "{\"observe\":true}")); // never forwarded
        await("all acked", () -> fake.acked().containsAll(List.of(a, b, c)));
        assertEquals(List.of(a, b, c), fake.acked(), "acknowledged in queue order");
        assertEquals(2, RECEIVED.size());
        Received first = RECEIVED.get(0);
        assertArrayEquals(body.getBytes(StandardCharsets.UTF_8), first.body());
        assertEquals("sha256=test-signature-f1", first.header("X-Hub-Signature-256"));
        assertEquals("f1", first.header("X-GitHub-Delivery"));
        assertEquals("push", first.header("X-GitHub-Event"));
        assertEquals("application/json", first.header("Content-Type"));
        assertEquals(a + "/1", first.header(Providers.FORWARDED_HEADER));
        assertNull(first.header("X-Gitlab-Token"));
        assertEquals("f2", RECEIVED.get(1).header("X-GitHub-Delivery"));
        assertEquals(2, EventsStats.get().forwarded.get());
        assertEquals(2, EventsStats.get().forwardedArrivals.get(), "the filter saw the forwards as forwards");
        assertEquals(0, EventsStats.get().stockArrivals.get());
        assertFalse(monitor().isActivated());
    }

    @Test
    void rejectedForwardRollsBackAndKeepsTheEventQueued() throws Exception {
        enable(Mode.DELIVER);
        hookStatus = 403;
        long s = fake.add(github("r1", false, "{}"));
        await("rolled back", () -> JrEventsConfiguration.get().getRolledBackTo() == Mode.OBSERVE);
        assertEquals(Mode.OBSERVE, JrEventsConfiguration.get().getEffectiveMode());
        assertTrue(JrEventsConfiguration.get().getRollbackReason().contains("HTTP 403"),
                JrEventsConfiguration.get().getRollbackReason());
        await("held after rollback", () -> EventsStats.get().heldCount() == 1);
        assertTrue(fake.queued(s), "not acknowledged: nothing is lost");
        assertTrue(monitor().isActivated());

        // An administrator fixes the endpoint and resets: the event is delivered.
        hookStatus = 200;
        monitor().reset();
        assertEquals(Mode.DELIVER, JrEventsConfiguration.get().getEffectiveMode());
        await("delivered", () -> fake.acked().contains(s));
        assertTrue(fake.attempts(s) >= 2, "redelivered by jr-events");
    }

    @Test
    void failedForwardIsRetriedThenRedelivered() throws Exception {
        JrEventsConfiguration.get().setAutoRollback(false);
        enable(Mode.DELIVER);
        HOOK_FAILURES.set(2); // two 503s, then 200: within one event's attempts
        long s = fake.add(github("t1", false, "{}"));
        await("delivered", () -> fake.acked().contains(s));
        assertEquals(3, RECEIVED.size());
        assertEquals(1, fake.attempts(s));

        // Failing longer than the attempts: not acknowledged, sent again by jr-events.
        EventsSubscriber.forwardAttempts = 1;
        HOOK_FAILURES.set(3);
        long t = fake.add(github("t2", false, "{}"));
        await("delivered after redelivery", () -> fake.acked().contains(t));
        assertTrue(fake.attempts(t) >= 4, "attempts " + fake.attempts(t));
        assertTrue(EventsStats.get().forwardFailures.get() >= 3);
        assertNull(JrEventsConfiguration.get().getRolledBackTo(), "auto rollback off");
    }

    @Test
    void gitlabTokenIsAddedFromACredential() throws Exception {
        SystemCredentialsProvider.getInstance().getCredentials().add(new StringCredentialsImpl(CredentialsScope.GLOBAL,
                "gitlab-token", "", Secret.fromString("test-token-placeholder")));
        SystemCredentialsProvider.getInstance().save();
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setGitlabPath("/" + HOOK + "/");
        cfg.setGitlabTokenCredentialsId("gitlab-token");
        assertEquals(HOOK + "/", cfg.getGitlabPath());
        enable(Mode.DELIVER);
        long s = fake.add(Event.newBuilder().setProvider(Provider.PROVIDER_GITLAB).setEventType("Push Hook")
                .setDeliveryId("g1")
                .addHeaders(Header.newBuilder().setName("X-Gitlab-Event").setValue("Push Hook"))
                .addHeaders(Header.newBuilder().setName("X-Gitlab-Token").setValue("must-not-be-sent"))
                .setPayload(ByteString.copyFromUtf8("{}")));
        await("delivered", () -> fake.acked().contains(s));
        assertEquals("test-token-placeholder", RECEIVED.get(0).header("X-Gitlab-Token"));
        assertEquals("Push Hook", RECEIVED.get(0).header("X-Gitlab-Event"));
    }

    @Test
    void providerWithoutEndpointIsHeldThenDeliveredOnceConfigured() throws Exception {
        enable(Mode.DELIVER);
        long s = fake.add(Event.newBuilder().setProvider(Provider.PROVIDER_BITBUCKET).setEventType("repo:refs_changed")
                .setPayload(ByteString.copyFromUtf8("{}")));
        long g = fake.add(github("o1", false, "{}"));
        await("github delivered", () -> fake.acked().contains(g));
        assertTrue(fake.queued(s));
        assertEquals(1, EventsStats.get().heldCount());
        assertTrue(monitor().getHeldProblem().contains("bitbucket"), monitor().getHeldProblem());

        JrEventsConfiguration.get().setBitbucketPath(HOOK + "/");
        await("bitbucket delivered", () -> fake.acked().contains(s));
        assertEquals(0, EventsStats.get().heldCount());
    }

    @Test
    void stockTrafficWhileDeliveringIsReported() throws Exception {
        enable(Mode.DELIVER);
        long s = fake.add(github("w1", false, "{}"));
        await("delivered", () -> fake.acked().contains(s));
        assertFalse(monitor().isActivated());
        assertEquals(200, stockPost("w2"));
        assertEquals(1, EventsStats.get().stockArrivalsWhileDelivering.get());
        assertTrue(monitor().isActivated());
        assertTrue(monitor().getDoubleDeliveryProblem().contains("twice"));
    }

    // ---------------------------------------------------------------- stream lifecycle

    @Test
    void reconnectsAfterStreamEndTakeoverAndOutage() throws Exception {
        enable(Mode.DELIVER);
        int before = fake.subscribes.get();
        fake.endStream(); // jr-events shutting down
        await("resubscribed", () -> fake.subscribes.get() > before && fake.subscribed());

        fake.down = true;
        fake.endStream();
        Thread.sleep(300);
        long s = fake.add(github("o2", false, "{}"));
        fake.down = false;
        await("delivered after outage", () -> fake.acked().contains(s));

        // A connection lost without notice: the status poller notices and reopens the stream.
        EventsStatusPoller.staleStreamMillis = 0;
        try {
            int n = fake.subscribes.get();
            fake.forgetSubscriber();
            Thread.sleep(5);
            EventsStatusPoller.poll();
            await("reopened", () -> fake.subscribes.get() > n);
        } finally {
            EventsStatusPoller.staleStreamMillis = 60_000;
        }
    }

    @Test
    void disablingStopsEverything() throws Exception {
        enable(Mode.OBSERVE);
        assertTrue(EventsSubscriber.get().isRunning());
        JrEventsConfiguration.get().setEnabled(false);
        await("stopped", () -> !EventsSubscriber.get().isRunning());
        await("unsubscribed", () -> !fake.subscribed());
        assertFalse(PluginServletFilter.hasFilter(StockWebhookFilter.INSTANCE));
        int calls = fake.calls.get();
        fake.add(github("x", true, "{}"));
        EventsStatusPoller.poll();
        Thread.sleep(200);
        assertEquals(calls, fake.calls.get());
    }

    @Test
    void maxInFlightIsSentAndClamped() throws Exception {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setMaxInFlight(5000);
        assertEquals(JrEventsConfiguration.MAX_MAX_IN_FLIGHT, cfg.getMaxInFlight());
        cfg.setMaxInFlight(2);
        enable(Mode.OBSERVE);
        assertEquals(2, fake.lastMaxInFlight);
        cfg.setMaxInFlight(0);
        assertEquals(JrEventsConfiguration.DEFAULT_MAX_IN_FLIGHT, cfg.getMaxInFlight());
        await("reconnected with the new limit", () -> fake.lastMaxInFlight == JrEventsConfiguration.DEFAULT_MAX_IN_FLIGHT);
    }

    /** §10.3 error-rate trigger: a failing jr-events drops delivery back to observe; events stay queued. */
    @Test
    void serviceErrorRateRollsDeliverBackToObserve() throws Exception {
        enable(Mode.DELIVER);
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setMinCallsForServiceRates(3);
        fake.down = true;
        for (int i = 0; i < 3; i++) {
            assertThrows(StatusRuntimeException.class,
                    () -> EventsConnection.get().blocking().getStatus(GetStatusRequest.getDefaultInstance()));
        }
        EventsConnection.get().probe();
        ExtensionList.lookupSingleton(EventsHealthProbe.class).checkRollbackTriggers();
        assertEquals(Mode.OBSERVE, cfg.getEffectiveMode());
        assertEquals(Mode.DELIVER, cfg.getMode(), "configured mode is kept");
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from DELIVER to OBSERVE: service error rate "),
                cfg.getRollbackReason());
        assertTrue(ExtensionList.lookupSingleton(EventsMigrationMonitor.class).isActivated());
        fake.down = false;
    }
}
