package io.github.jenkinsrust.events;

import hudson.Extension;
import hudson.model.AsyncPeriodicWork;
import hudson.model.TaskListener;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.proto.events.v1.GetStatusRequest;
import io.github.jenkinsrust.proto.events.v1.GetStatusResponse;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.util.Locale;
import java.util.concurrent.TimeUnit;
import java.util.logging.Level;

/**
 * Every 30 seconds while the adapter is active: asks jr-events for its queue status
 * ({@code GetStatus}, with the configured deadline) for the configuration page, settles old
 * comparisons ({@link ObservationLedger#sweep}), and reopens the event stream when jr-events reports
 * no subscriber although the adapter thinks its stream is open (a connection lost without notice).
 * Runs on a Jenkins timer thread and holds no Jenkins lock.
 */
@Extension
public class EventsStatusPoller extends AsyncPeriodicWork {

    /** How long a stream must be open before "no subscriber" is believed, in milliseconds. */
    static volatile long staleStreamMillis = 60_000;

    private static volatile String lastStatus = "not checked yet";

    /** Creates the periodic work. */
    public EventsStatusPoller() {
        super("jr-events status poll");
    }

    /** @return the last status, for the configuration page */
    static String lastStatus() {
        return lastStatus;
    }

    @Override
    public long getRecurrencePeriod() {
        return TimeUnit.SECONDS.toMillis(30);
    }

    @Override
    protected void execute(TaskListener listener) {
        poll();
    }

    /** One poll; also called from tests. */
    static void poll() {
        ObservationLedger.get().sweep(System.currentTimeMillis());
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        if (!cfg.isActive()) {
            lastStatus = "adapter disabled";
            return;
        }
        EventsConnection conn = EventsConnection.get();
        if (!conn.isUpForDecision()) {
            lastStatus = "not polled: " + conn.describeHealth();
            return;
        }
        GetStatusResponse st;
        try {
            st = conn.blocking().getStatus(GetStatusRequest.getDefaultInstance());
        } catch (StatusRuntimeException e) {
            lastStatus = GrpcChannels.describe(e, cfg.isTlsEnabled(), EventsConnection.SERVICE);
            return;
        }
        long oldestAge = st.getOldestReceivedUnixMillis() == 0 ? 0
                : Math.max(0, System.currentTimeMillis() - st.getOldestReceivedUnixMillis());
        lastStatus = String.format(Locale.ROOT, "jr-events mode %s; %d queued (%d in flight, %d bytes)%s; subscriber %s",
                st.getObserveOnly() ? "observe" : "deliver", st.getQueued(), st.getInFlight(), st.getQueuedBytes(),
                oldestAge == 0 ? "" : ", oldest " + TimeUnit.MILLISECONDS.toSeconds(oldestAge) + " s old",
                st.getSubscribed() ? "connected" : "none");
        EventsSubscriber sub = EventsSubscriber.get();
        long opened = sub.streamOpenedAt();
        if (!st.getSubscribed() && opened != 0 && System.currentTimeMillis() - opened > staleStreamMillis) {
            sub.restartStream("jr-events reports no subscriber");
        }
    }

    @Override
    protected Level getNormalLoggingLevel() {
        return Level.FINEST;
    }
}
