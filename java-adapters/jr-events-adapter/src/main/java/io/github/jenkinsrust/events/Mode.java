package io.github.jenkinsrust.events;

import io.github.jenkinsrust.common.MigrationLadder;

/**
 * How the adapter uses jr-events once it is enabled: the stage of the migration ladder
 * (docs/10-migration-plan.md §10.3). The order matters: automatic rollback drops one stage
 * ({@link MigrationLadder}). The constant names are saved in the configuration XML and used in
 * JCasC: never rename or reorder them.
 */
public enum Mode {
    /**
     * Stage 1, observe. Webhooks still reach the SCM plugin endpoints directly; jr-events gets a
     * mirrored copy (its default {@code observe} mode, events marked {@code observe_only}). The
     * adapter subscribes, counts each event, compares it with the deliveries the stock endpoints
     * received, and acknowledges it. It never forwards anything, so it never triggers a build.
     * Events not marked {@code observe_only} (jr-events in {@code deliver} mode) are held in the
     * queue, unacknowledged, until the adapter runs in {@link #DELIVER}.
     */
    OBSERVE,
    /**
     * Stage 3, jr-events primary. Webhooks reach the controller only through jr-events. Each event
     * not marked {@code observe_only} is re-posted, byte for byte with its signature headers, to the
     * SCM plugin endpoint configured for its provider, and acknowledged only after the endpoint
     * answered 2xx. Events marked {@code observe_only} are still only compared, never forwarded.
     */
    DELIVER,
    /**
     * Native delivery ("Native" mode of docs/components/events.md). As {@link #DELIVER}, except
     * that each event is first offered to the installed {@link NativeEventFactory} extensions: the
     * first one that builds an SCM event for it wins, the event is fired inside Jenkins through
     * scm-api, and the webhook is acknowledged without an HTTP request. An event no factory takes
     * (or every event, if scm-api is not installed) is forwarded exactly as in {@link #DELIVER}.
     * Rollback drops to {@link #DELIVER}.
     */
    NATIVE;

    /** @return the stage below this one, or null for {@link #OBSERVE} */
    Mode lower() {
        return MigrationLadder.lower(this);
    }
}
