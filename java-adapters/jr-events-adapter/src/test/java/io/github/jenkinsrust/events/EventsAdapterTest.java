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
import io.github.jenkinsrust.proto.events.v1.RefChange;
import hudson.scm.SCM;
import jenkins.scm.api.SCMEvent;
import jenkins.scm.api.SCMEventListener;
import jenkins.scm.api.SCMHead;
import jenkins.scm.api.SCMHeadEvent;
import jenkins.scm.api.SCMNavigator;
import jenkins.scm.api.SCMRevision;
import jenkins.scm.api.SCMSource;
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

    /** What {@link TestFactory} does with events whose delivery id starts with {@code n}. */
    enum FactoryBehaviour { TAKE, THROW }

    static volatile FactoryBehaviour factoryBehaviour = FactoryBehaviour.TAKE;
    static final List<SCMHeadEvent<?>> FIRED = Collections.synchronizedList(new ArrayList<>());

    /** A head event as an SCM plugin's factory would build it; matches nothing, so it builds nothing. */
    static final class TestHeadEvent extends SCMHeadEvent<NativeWebhook> {
        TestHeadEvent(SCMEvent.Type type, NativeWebhook w) {
            super(type, w.getReceivedMillis(), w, NativeWebhook.ORIGIN);
        }

        @Override
        public boolean isMatch(SCMNavigator navigator) {
            return false;
        }

        @Override
        public String getSourceName() {
            return getPayload().getRepository();
        }

        @Override
        public Map<SCMHead, SCMRevision> heads(SCMSource source) {
            return Collections.emptyMap();
        }

        @Override
        public boolean isMatch(SCM scm) {
            return false;
        }
    }

    /** Stands in for an SCM plugin's native event factory: takes deliveries starting with {@code n}. */
    @TestExtension
    public static class TestFactory extends NativeEventFactory {
        @Override
        public SCMEvent<?> create(NativeWebhook w) {
            if (!w.getDeliveryId().startsWith("n")) {
                return null;
            }
            if (factoryBehaviour == FactoryBehaviour.THROW) {
                throw new IllegalStateException("test factory failure");
            }
            SCMEvent.Type type = switch (w.getRefChange()) {
                case CREATED -> SCMEvent.Type.CREATED;
                case DELETED -> SCMEvent.Type.REMOVED;
                default -> SCMEvent.Type.UPDATED;
            };
            return new TestHeadEvent(type, w);
        }
    }

    /** Records the head events scm-api dispatches. */
    @TestExtension
    public static class Listener extends SCMEventListener {
        @Override
        public void onSCMHeadEvent(SCMHeadEvent<?> event) {
            if (event instanceof TestHeadEvent) {
                FIRED.add(event);
            }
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
        FIRED.clear();
        factoryBehaviour = FactoryBehaviour.TAKE;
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

    @Test
    void stockRequestsTheEndpointRefusedAreNoDiscrepancy() throws Exception {
        // Anyone can POST to a stock endpoint with a made-up delivery id. The plugin refuses it
        // (no valid signature); it must not count as a delivery jr-events missed.
        enable(Mode.OBSERVE);
        ObservationLedger.matchWindowMillis = 1;
        hookStatus = 403;
        assertEquals(403, stockPost("forged-1"));
        Thread.sleep(5);
        EventsStatusPoller.poll();
        assertEquals(0, ObservationLedger.get().counts().onlyStock());
        assertEquals(1, EventsStats.get().stockRefused.get());
        assertFalse(monitor().isActivated());

        // A real delivery the endpoint refused still pairs with the copy jr-events received.
        ObservationLedger.matchWindowMillis = 5 * 60 * 1000L;
        assertEquals(403, stockPost("d1"));
        long s = fake.add(github("d1", true, "{}"));
        await("acked", () -> fake.acked().contains(s));
        assertEquals(1, ObservationLedger.get().counts().matched());
    }

    @Test
    void refusedStockRequestsWhileDeliveringAreNoDoubleDelivery() throws Exception {
        enable(Mode.DELIVER);
        long s = fake.add(github("w1", false, "{}"));
        await("delivered", () -> fake.acked().contains(s));
        hookStatus = 403;
        assertEquals(403, stockPost("forged-2"));
        assertEquals(0, EventsStats.get().stockArrivalsWhileDelivering.get());
        assertFalse(monitor().isActivated());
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

    // ---------------------------------------------------------------- native

    /**
     * Golden corpus case {@code events-native-push}, adapter side: events a factory takes are fired
     * through scm-api with the normalised fields and acknowledged without an HTTP request; events no
     * factory takes are forwarded byte for byte, as in Deliver.
     */
    @Test
    void eventsNativePushFiresScmEventsAndForwardsTheRest() throws Exception {
        enable(Mode.NATIVE);
        assertTrue(NativeDelivery.available(), "scm-api is on the test classpath");
        assertEquals(1, NativeDelivery.factoryCount());
        long created = fake.add(github("n1", false, "{\"created\":true}").setGitRef("refs/heads/feature")
                .setHead("2222222222222222222222222222222222222222").setRefChange(RefChange.REF_CHANGE_CREATED)
                .addRepositoryUrls("https://scm.example.invalid/owner/repo"));
        long deleted = fake.add(github("n2", false, "{}").setRefChange(RefChange.REF_CHANGE_DELETED));
        long forwarded = fake.add(github("f9", false, "{\"forward\":1}"));
        long observed = fake.add(github("n3", true, "{}")); // observe_only: never delivered
        await("all acked", () -> fake.acked().containsAll(List.of(created, deleted, forwarded, observed)));
        assertEquals(List.of(created, deleted, forwarded, observed), fake.acked(), "queue order");
        await("fired", () -> FIRED.size() == 2);

        // scm-api dispatches on a thread pool: the listener may see them in either order.
        SCMHeadEvent<?> first = FIRED.stream().filter(ev -> ev.getType() == SCMEvent.Type.CREATED).findFirst()
                .orElseThrow(() -> new AssertionError("no CREATED event: " + FIRED));
        assertEquals(SCMEvent.Type.CREATED, first.getType());
        assertEquals(NativeWebhook.ORIGIN, first.getOrigin());
        NativeWebhook w = (NativeWebhook) first.getPayload();
        assertTrue(w.getReceivedMillis() > 0);
        assertEquals(w.getReceivedMillis(), first.getTimestamp(), "timestamp: when jr-events accepted it");
        assertEquals("github", w.getProvider());
        assertEquals("push", w.getEventType());
        assertEquals("owner/repo", w.getRepository());
        assertEquals("refs/heads/feature", w.getRef());
        assertEquals(NativeWebhook.RefChange.CREATED, w.getRefChange());
        assertEquals(List.of("https://scm.example.invalid/owner/repo"), w.getRepositoryUrls());
        assertEquals("sha256=test-signature-n1", w.getHeader("x-hub-signature-256"));
        assertArrayEquals("{\"created\":true}".getBytes(StandardCharsets.UTF_8), w.getPayload());
        assertTrue(FIRED.stream().anyMatch(ev -> ev.getType() == SCMEvent.Type.REMOVED), FIRED.toString());

        assertEquals(1, RECEIVED.size(), "only the event no factory took was forwarded");
        assertEquals("f9", RECEIVED.get(0).header("X-GitHub-Delivery"));
        assertArrayEquals("{\"forward\":1}".getBytes(StandardCharsets.UTF_8), RECEIVED.get(0).body());
        EventsStats stats = EventsStats.get();
        assertEquals(2, stats.nativeFired.get());
        assertEquals(1, stats.nativeFallbacks.get());
        assertEquals(1, stats.forwarded.get());
        assertTrue(stats.describe().contains("native: 2 fired"), stats.describe());
        assertFalse(monitor().isActivated());

        // Stock traffic while delivering natively is still reported (double builds).
        assertEquals(200, stockPost("w9"));
        assertEquals(1, stats.stockArrivalsWhileDelivering.get());
    }

    @Test
    void nativeFailureRollsBackToDeliverAndForwards() throws Exception {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        cfg.setMinEventsForRates(1);
        factoryBehaviour = FactoryBehaviour.THROW;
        enable(Mode.NATIVE);
        long s = fake.add(github("n1", false, "{}"));
        await("rolled back", () -> cfg.getRolledBackTo() == Mode.DELIVER);
        assertEquals(Mode.DELIVER, cfg.getEffectiveMode());
        assertEquals(Mode.NATIVE, cfg.getMode(), "configured mode is kept");
        assertTrue(cfg.getRollbackReason().contains("native delivery of github 'push'"), cfg.getRollbackReason());
        assertTrue(cfg.getRollbackReason().contains("test factory failure"), cfg.getRollbackReason());

        // Not acknowledged when the factory failed: jr-events sends it again, and DELIVER forwards it.
        await("forwarded after rollback", () -> fake.acked().contains(s));
        assertTrue(fake.attempts(s) >= 2, "redelivered by jr-events");
        assertEquals(1, RECEIVED.size());
        assertTrue(FIRED.isEmpty());
        assertTrue(EventsStats.get().nativeFailures.get() >= 1);
        assertTrue(monitor().isActivated());

        // An administrator resets: native again.
        factoryBehaviour = FactoryBehaviour.TAKE;
        monitor().reset();
        assertEquals(Mode.NATIVE, cfg.getEffectiveMode());
        long t = fake.add(github("n2", false, "{}"));
        await("fired", () -> fake.acked().contains(t) && FIRED.size() == 1);
        assertEquals(1, RECEIVED.size(), "not forwarded");
    }

    @Test
    void nativeModeValidationNamesTheFactories() throws Exception {
        String msg = JrEventsConfiguration.get().doCheckMode(Mode.NATIVE.name()).getMessage();
        assertTrue(msg.contains("1 native event factory"), msg);
        assertTrue(msg.contains("mutual TLS"), msg);
        assertTrue(JrEventsConfiguration.get().doFillModeItems().stream().anyMatch(o -> o.value.equals("NATIVE")));
    }
}
