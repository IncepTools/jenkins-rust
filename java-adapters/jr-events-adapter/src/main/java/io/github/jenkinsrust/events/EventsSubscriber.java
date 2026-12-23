package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.init.InitMilestone;
import hudson.init.Initializer;
import hudson.init.TermMilestone;
import hudson.init.Terminator;
import io.github.jenkinsrust.common.ChannelSettings;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.proto.events.v1.AckRequest;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.Provider;
import io.github.jenkinsrust.proto.events.v1.SubscribeRequest;
import io.github.jenkinsrust.shaded.io.grpc.Context;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.net.URI;
import java.time.Duration;
import java.util.Iterator;
import java.util.List;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.model.Jenkins;
import org.jenkinsci.plugins.plaincredentials.StringCredentials;

/**
 * Keeps one {@code Subscribe} stream open to jr-events while the adapter is active, on its own
 * daemon thread, and hands each event to a {@link ForwardingDispatcher}: {@code forwardConcurrency}
 * worker threads handle events of different repositories in parallel, and the events of one
 * repository one at a time, in queue order. Each event is handled as follows:
 *
 * <ul>
 *   <li>{@code observe_only} events (jr-events in its default {@code observe} mode) are compared
 *       with the stock endpoints ({@link ObservationLedger}) and acknowledged. Never forwarded.</li>
 *   <li>Other events, in {@link Mode#OBSERVE}: held, unacknowledged, so they stay queued in
 *       jr-events until the adapter delivers them. Nothing is dropped.</li>
 *   <li>Other events, in {@link Mode#DELIVER}: forwarded to the provider's configured endpoint
 *       ({@link EventForwarder}) and acknowledged only after a 2xx answer. A rejected or failed
 *       forward ends the stream; after a backoff the adapter subscribes again, and jr-events sends
 *       the unacknowledged events again, in queue order. Delivery is at least once: an event can reach
 *       the endpoint twice if its Ack is lost.</li>
 *   <li>Other events, in {@link Mode#NATIVE}: offered to the {@link NativeEventFactory} extensions
 *       first ({@link NativeDelivery}). An event a factory built is fired through scm-api and the
 *       webhook acknowledged; an event no factory takes, or every event when scm-api is not active,
 *       is forwarded as in {@link Mode#DELIVER}; a factory failure ends the stream like a failed
 *       forward.</li>
 * </ul>
 *
 * <p>Network rules (docs/03-architecture.md §3.7): {@code Ack} has the configured deadline; the
 * stream has none and is cancelled instead (configuration change, rollback, shutdown, or the
 * {@link EventsStatusPoller} finding that jr-events no longer sees this subscriber). Each forward
 * has its own timeout. Reconnects back off from 1 s to 60 s, and a new stream is opened only after
 * the workers finished the old one's events. No Jenkins lock is held at any point. Memory is
 * bounded: jr-events sends at most {@code max_in_flight} unacknowledged events, and the
 * dispatcher stops reading the stream while it holds more than {@link #MAX_BUFFERED_BYTES} of
 * payloads. Accepted events are acknowledged in batches ({@code Ack} takes many sequences).
 *
 * <p>jr-events allows one subscriber: a new {@code Subscribe} takes over and ends the older
 * stream. Connect one controller per jr-events queue.
 */
@Extension
public final class EventsSubscriber {

    private static final Logger LOGGER = Logger.getLogger(EventsSubscriber.class.getName());

    /** Backoff between reconnects, in milliseconds. Tests shorten them. */
    static volatile long initialBackoffMillis = 1_000;
    static volatile long maxBackoffMillis = 60_000;
    /** Attempts per forward when no answer or a 5xx arrives, and the pause before a retry. */
    static volatile int forwardAttempts = 3;
    static volatile long forwardRetryMillis = 1_000;
    /**
     * Payload bytes the forwarders may hold at once; past it the stream is not read further and
     * gRPC flow control keeps the rest in jr-events. One event is always admitted.
     */
    static final long MAX_BUFFERED_BYTES = 64L * 1024 * 1024;

    private static volatile boolean initialized;

    private final Object lock = new Object();
    // Guarded by lock.
    private Thread thread;
    private Context.CancellableContext current;
    private Snapshot currentSnapshot;
    private boolean reconnectNow;

    private volatile boolean stopping;
    private volatile long streamOpenedAt;

    /** The settings an open stream depends on: a change reconnects, so held events are re-judged. */
    private record Snapshot(ChannelSettings channel, Mode mode, int maxInFlight, int concurrency, String forwarding) {
        static Snapshot of(JrEventsConfiguration cfg) {
            // Newlines can't appear in any of these settings: a safe separator.
            String forwarding = String.join("\n", cfg.getForwardBaseUrl(), cfg.getGithubPath(), cfg.getGitlabPath(),
                    cfg.getGiteaPath(), cfg.getBitbucketPath(), cfg.getGitlabTokenCredentialsId());
            return new Snapshot(cfg.channelSettings(), cfg.getEffectiveMode(), cfg.getMaxInFlight(),
                    cfg.getForwardConcurrency(), forwarding);
        }
    }

    /** @return the singleton */
    public static @NonNull EventsSubscriber get() {
        return ExtensionList.lookupSingleton(EventsSubscriber.class);
    }

    /** Starts the subscriber if the adapter is on, once Jenkins has loaded its configuration. */
    @Initializer(after = InitMilestone.JOB_CONFIG_ADAPTED)
    public static void start() {
        initialized = true;
        get().reconcile();
    }

    /** Stops the stream and the thread when Jenkins stops. */
    @Terminator(before = TermMilestone.COMPLETED)
    public static void stop() {
        initialized = false;
        EventsSubscriber s = ExtensionList.lookup(EventsSubscriber.class).get(EventsSubscriber.class);
        if (s != null) {
            s.shutdown();
        }
    }

    /** Called after each configuration save; does nothing before Jenkins finished starting. */
    static void reconcileIfRunning() {
        if (!initialized || Jenkins.getInstanceOrNull() == null) {
            return;
        }
        EventsSubscriber s = ExtensionList.lookup(EventsSubscriber.class).get(EventsSubscriber.class);
        if (s != null) {
            s.reconcile();
        }
    }

    /**
     * Applies the current configuration: starts or stops the thread and the stock webhook filter,
     * and reconnects if the stream's settings changed. Never does network I/O.
     */
    void reconcile() {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        boolean active = cfg.isActive() && !stopping;
        StockWebhookFilter.install(active);
        synchronized (lock) {
            if (active) {
                Snapshot s = Snapshot.of(cfg);
                if (current == null) {
                    reconnectNow = true; // waiting between attempts: try again with the new settings
                } else if (!s.equals(currentSnapshot)) {
                    reconnectNow = true;
                    current.cancel(null);
                }
                if (thread == null) {
                    thread = new Thread(this::run, "jr-events subscriber");
                    thread.setDaemon(true);
                    thread.start();
                }
            } else {
                reconnectNow = true; // wakes a waiting thread, which then sees it must stop
                if (current != null) {
                    current.cancel(null);
                }
            }
            lock.notifyAll();
        }
    }

    /** Ends the open stream; the thread subscribes again at once (used by the status poller). */
    void restartStream(@NonNull String why) {
        synchronized (lock) {
            if (current != null) {
                LOGGER.log(Level.INFO, "jr-events adapter: reopening the event stream: {0}", why);
                reconnectNow = true;
                current.cancel(null);
            }
        }
    }

    /** @return when the open stream was opened (epoch millis), or 0 when none is open */
    long streamOpenedAt() {
        return streamOpenedAt;
    }

    /** @return whether the subscriber thread is running */
    boolean isRunning() {
        synchronized (lock) {
            return thread != null;
        }
    }

    private void shutdown() {
        Thread t;
        synchronized (lock) {
            stopping = true;
            if (current != null) {
                current.cancel(null);
            }
            t = thread;
            lock.notifyAll();
        }
        StockWebhookFilter.install(false);
        if (t != null) {
            t.interrupt();
            try {
                t.join(5_000);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
    }

    private void run() {
        long backoff = initialBackoffMillis;
        while (true) {
            JrEventsConfiguration cfg = JrEventsConfiguration.get();
            synchronized (lock) {
                if (stopping || !cfg.isActive()) {
                    thread = null;
                    return;
                }
                reconnectNow = false;
            }
            Ended ended;
            try {
                ended = connectAndStream(cfg);
            } catch (RuntimeException e) {
                LOGGER.log(Level.WARNING, "jr-events adapter: subscriber failed", e);
                EventsStats.get().error(e.toString());
                ended = Ended.FAILED;
            }
            boolean now;
            synchronized (lock) {
                now = reconnectNow;
            }
            if (now) {
                backoff = initialBackoffMillis;
                continue;
            }
            if (ended == Ended.HEALTHY) {
                backoff = initialBackoffMillis;
            }
            if (!pause(backoff)) {
                continue; // woken by a configuration change: re-read it at once
            }
            backoff = Math.min(Math.max(backoff, 1) * 2, maxBackoffMillis);
        }
    }

    /** @return true if the full time passed, false if woken early (settings changed) or stopping */
    private boolean pause(long millis) {
        long end = System.currentTimeMillis() + millis;
        synchronized (lock) {
            while (!stopping && !reconnectNow) {
                long left = end - System.currentTimeMillis();
                if (left <= 0) {
                    return true;
                }
                try {
                    lock.wait(left);
                } catch (InterruptedException e) {
                    return false; // shutdown interrupts; the loop re-checks stopping
                }
            }
            return false;
        }
    }

    private enum Ended {
        /** The stream ran for a while or delivered events: reconnect after the shortest backoff. */
        HEALTHY,
        /** Failed, refused, or ended at once: back off. */
        FAILED
    }

    private Ended connectAndStream(JrEventsConfiguration cfg) {
        EventsConnection conn = EventsConnection.get();
        if (!conn.isUp()) {
            conn.probe(); // our own thread, each call with its deadline
            if (!conn.isUp()) {
                EventsStats.get().error(conn.describeHealth());
                return Ended.FAILED;
            }
        }
        Snapshot snap = Snapshot.of(cfg);
        Context.CancellableContext ctx = Context.current().withCancellation();
        synchronized (lock) {
            if (stopping) {
                ctx.cancel(null);
                return Ended.FAILED;
            }
            current = ctx;
            currentSnapshot = snap;
        }
        long opened = System.currentTimeMillis();
        boolean delivered = false;
        ForwardingDispatcher dispatcher = new ForwardingDispatcher(snap.concurrency(), MAX_BUFFERED_BYTES,
                this::handle, seqs -> ack(seqs, conn, cfg), () -> ctx.cancel(null),
                "jr-events forwarder");
        try {
            SubscribeRequest req = SubscribeRequest.newBuilder().setMaxInFlight(snap.maxInFlight()).build();
            // The call is bound to ctx: cancelling ctx ends the stream. Ack runs outside ctx.
            Iterator<Event> it = ctx.call(() -> conn.streaming().subscribe(req));
            EventsStats.get().subscriptions.incrementAndGet();
            streamOpenedAt = opened;
            LOGGER.log(Level.FINE, "jr-events adapter: subscribed (max in flight {0}, concurrency {1}, mode {2})",
                    new Object[] {snap.maxInFlight(), snap.concurrency(), snap.mode()});
            while (true) {
                long w = System.nanoTime();
                boolean more = it.hasNext();
                EventsStats.get().waitNanos.add(System.nanoTime() - w);
                if (!more) {
                    break;
                }
                Event e = it.next();
                delivered = true;
                EventsStats.get().received.incrementAndGet();
                if (!dispatcher.submit(e) || ctx.isCancelled()) {
                    return Ended.FAILED;
                }
            }
            // Ended by jr-events without an error: another subscriber took over, or it is stopping.
            EventsStats.get().error("the event stream was ended by jr-events (another subscriber took over, "
                    + "or the service is stopping)");
            return delivered || System.currentTimeMillis() - opened > 30_000 ? Ended.HEALTHY : Ended.FAILED;
        } catch (StatusRuntimeException e) {
            if (dispatcher.failed()) {
                return Ended.FAILED; // a forward or an Ack failed and ended the stream
            }
            if (!ctx.isCancelled()) {
                String why = GrpcChannels.describe(e, snap.channel().tls(), EventsConnection.SERVICE);
                EventsStats.get().error(why);
                LOGGER.log(Level.INFO, "jr-events adapter: event stream ended: {0}", why);
                conn.probeAsync();
            }
            return delivered ? Ended.HEALTHY : Ended.FAILED;
        } catch (InterruptedException e) {
            // Jenkins is stopping: shutdown() interrupts this thread.
            return Ended.FAILED;
        } catch (Exception e) {
            // ctx.call declares Exception; subscribe itself only throws StatusRuntimeException.
            EventsStats.get().error(e.toString());
            return Ended.FAILED;
        } finally {
            ctx.cancel(null);
            // Never overlap two streams: events still being forwarded finish (and are
            // acknowledged) before the next Subscribe makes jr-events send the rest again.
            dispatcher.finish(stopping, stopping ? 5_000 : finishWaitMillis(cfg));
            streamOpenedAt = 0;
            synchronized (lock) {
                if (current == ctx) {
                    current = null;
                    currentSnapshot = null;
                }
            }
        }
    }

    /** Longest time one event can take: every forward attempt, the pauses between, and an Ack. */
    private static long finishWaitMillis(JrEventsConfiguration cfg) {
        int attempts = Math.max(1, forwardAttempts);
        long pauses = forwardRetryMillis * attempts * (attempts - 1) / 2;
        return (cfg.getForwardTimeoutSeconds() * (long) attempts + cfg.getDeadlineSeconds()) * 1000L + pauses;
    }

    private static String describe(Event e) {
        return Providers.name(e.getProvider()) + " '" + e.getEventType() + "' #" + e.getSequence()
                + (e.getDeliveryId().isEmpty() ? "" : " (delivery " + e.getDeliveryId() + ")");
    }

    /**
     * Handles one event, on a worker thread of the {@link ForwardingDispatcher}.
     *
     * @return whether to acknowledge the event, hold it, or end the stream
     */
    private ForwardingDispatcher.Outcome handle(Event e) throws InterruptedException {
        EventsStats stats = EventsStats.get();
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        Provider provider = e.getProvider();
        String path = Providers.path(cfg, provider);

        if (e.getObserveOnly()) {
            // The stock endpoint received this webhook too: compare, never forward.
            if (ObservationLedger.get().recordJrEvents(e.getSequence(), Providers.name(provider), e.getDeliveryId(),
                    !path.isEmpty(), System.currentTimeMillis())) {
                stats.observed.incrementAndGet();
            }
            return ForwardingDispatcher.Outcome.ACK;
        }

        Mode mode = cfg.getEffectiveMode();
        if (mode == Mode.OBSERVE) {
            stats.hold(e.getSequence(), "jr-events runs in deliver mode but the adapter is in "
                    + mode + "; set the adapter to Deliver, or jr-events back to observe");
            return ForwardingDispatcher.Outcome.CONTINUE;
        }
        if (mode == Mode.NATIVE) {
            NativeDelivery.Result r = NativeDelivery.deliver(e);
            switch (r.kind()) {
                case FIRED -> {
                    stats.nativeFired.incrementAndGet();
                    EventsMigrationGuard.get().recordNativeFired(mode);
                    return ForwardingDispatcher.Outcome.ACK;
                }
                case FAILED -> {
                    String what = describe(e);
                    stats.nativeFailures.incrementAndGet();
                    stats.error("native delivery of " + what + " failed: " + r.detail());
                    LOGGER.log(Level.WARNING, "jr-events adapter: native delivery of {0} failed: {1}; not "
                            + "acknowledged, it stays queued in jr-events", new Object[] {what, r.detail()});
                    EventsMigrationGuard.get().recordNativeFailed(what, r.detail(), mode);
                    return ForwardingDispatcher.Outcome.FAIL;
                }
                default -> {
                    // No factory for it (or no scm-api): forward it, exactly as in DELIVER.
                    stats.nativeFallbacks.incrementAndGet();
                    stats.nativeFallbackReason(r.detail());
                }
            }
        }
        String base = cfg.effectiveForwardBaseUrl();
        if (path.isEmpty() || base == null) {
            stats.hold(e.getSequence(), path.isEmpty()
                    ? "no endpoint path is configured for " + Providers.name(provider)
                            + (mode == Mode.NATIVE ? " and no native event factory took it" : "")
                    : "no forward base URL and no Jenkins URL is set");
            return ForwardingDispatcher.Outcome.CONTINUE;
        }
        URI uri;
        try {
            uri = URI.create(base + path);
            if (uri.getScheme() == null || uri.getHost() == null
                    || !(uri.getScheme().equalsIgnoreCase("http") || uri.getScheme().equalsIgnoreCase("https"))) {
                throw new IllegalArgumentException("not an http(s) URL");
            }
        } catch (IllegalArgumentException ex) {
            stats.hold(e.getSequence(), "the forward URL " + base + path + " is not valid: " + ex.getMessage());
            return ForwardingDispatcher.Outcome.CONTINUE;
        }
        String token = null;
        if (provider == Provider.PROVIDER_GITLAB && !cfg.getGitlabTokenCredentialsId().isEmpty()) {
            StringCredentials c = JrEventsConfiguration.lookupToken(cfg.getGitlabTokenCredentialsId());
            if (c == null) {
                stats.hold(e.getSequence(), "the GitLab token credential '" + cfg.getGitlabTokenCredentialsId()
                        + "' was not found");
                return ForwardingDispatcher.Outcome.CONTINUE;
            }
            token = c.getSecret().getPlainText();
        }
        return forward(e, uri, token, cfg, mode);
    }

    private ForwardingDispatcher.Outcome forward(Event e, URI uri, @CheckForNull String token,
            JrEventsConfiguration cfg, Mode mode) throws InterruptedException {
        EventsStats stats = EventsStats.get();
        String what = describe(e);
        EventForwarder.Result r;
        int attempts = Math.max(1, forwardAttempts);
        int attempt = 1;
        while (true) {
            long t0 = System.nanoTime();
            r = EventForwarder.forward(e, uri, token, Duration.ofSeconds(cfg.getForwardTimeoutSeconds()));
            stats.forwardNanos.add(System.nanoTime() - t0);
            stats.forwardCalls.increment();
            if (r.accepted() || r.rejected() && r.status() < 500 || attempt >= attempts || stopping) {
                break;
            }
            // Not acknowledged if interrupted here: jr-events sends it again.
            Thread.sleep(forwardRetryMillis * attempt);
            attempt++;
        }
        if (r.accepted()) {
            stats.forwarded.incrementAndGet();
            EventsMigrationGuard.get().recordForwarded(mode);
            return ForwardingDispatcher.Outcome.ACK;
        }
        if (r.rejected() && r.status() < 500) {
            stats.rejected.incrementAndGet();
            stats.error("the endpoint " + uri + " answered HTTP " + r.status() + " to " + what);
            LOGGER.log(Level.WARNING, "jr-events adapter: {0} answered HTTP {1} to {2}; not acknowledged, it stays "
                    + "queued in jr-events", new Object[] {uri, r.status(), what});
            EventsMigrationGuard.get().recordRejected(what, r.status(), mode);
            return ForwardingDispatcher.Outcome.FAIL;
        }
        String reason = r.error() != null ? r.error() : "HTTP " + r.status();
        stats.forwardFailures.incrementAndGet();
        stats.error("forward of " + what + " to " + uri + " failed: " + reason);
        LOGGER.log(Level.INFO, "jr-events adapter: forward of {0} to {1} failed after {2} attempt(s): {3}",
                new Object[] {what, uri, attempts, reason});
        EventsMigrationGuard.get().recordForwardFailed(what, reason, mode);
        return ForwardingDispatcher.Outcome.FAIL;
    }

    /** Acknowledges a batch of handled events in one call, with the configured deadline. */
    private static boolean ack(List<Long> sequences, EventsConnection conn, JrEventsConfiguration cfg) {
        EventsStats stats = EventsStats.get();
        long t0 = System.nanoTime();
        try {
            conn.blocking().ack(AckRequest.newBuilder().addAllSequences(sequences).build());
            stats.ackNanos.add(System.nanoTime() - t0);
            stats.ackCalls.increment();
            stats.acked.addAndGet(sequences.size());
            for (long seq : sequences) {
                stats.release(seq);
            }
            return true;
        } catch (StatusRuntimeException ex) {
            String why = GrpcChannels.describe(ex, cfg.isTlsEnabled(), EventsConnection.SERVICE);
            String which = sequences.size() == 1 ? "#" + sequences.get(0)
                    : sequences.size() + " events (#" + sequences.get(0) + " to #" + sequences.get(sequences.size() - 1) + ")";
            stats.error("Ack of " + which + " failed: " + why);
            return false; // jr-events sends them again after the new Subscribe
        }
    }
}
