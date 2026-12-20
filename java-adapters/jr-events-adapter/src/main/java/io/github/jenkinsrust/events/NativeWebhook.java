package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.Header;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * One webhook from jr-events, as {@link NativeEventFactory} extensions see it in Native mode: the
 * fields jr-events normalised at intake, plus the original payload and headers.
 *
 * <p>jr-events checked the webhook's signature against the provider's shared secret before it
 * queued it, and the adapter receives it over the gRPC channel only (mutual TLS recommended). The
 * SCM plugin does not check the signature again in Native mode. The shared-secret token of GitLab
 * ({@code X-Gitlab-Token}) is never part of the headers.
 *
 * <p>This class is a stable view: it does not expose the generated protocol classes, which are
 * relocated inside jr-common-adapter. Immutable; {@link #getPayload()} returns a copy.
 */
public final class NativeWebhook {

    /** Origin to give events built from a webhook ({@code SCMEvent#getOrigin()}). */
    public static final String ORIGIN = "jr-events";

    /** How a push changed its ref, as jr-events read it from the payload. */
    public enum RefChange {
        /** Not a push, a push jr-events could not read, or an event queued before jr-events read this. */
        UNKNOWN,
        /** The ref was created. */
        CREATED,
        /** The ref existed and now points at another commit. */
        UPDATED,
        /** The ref was deleted. */
        DELETED
    }

    private final Event event;

    NativeWebhook(@NonNull Event event) {
        this.event = event;
    }

    /** @return the event's position in the jr-events queue */
    public long getSequence() {
        return event.getSequence();
    }

    /** @return {@code github}, {@code gitlab}, {@code gitea} or {@code bitbucket} */
    public @NonNull String getProvider() {
        return Providers.name(event.getProvider());
    }

    /** @return the provider's event type header, unchanged, for example {@code push} or {@code Push Hook} */
    public @NonNull String getEventType() {
        return event.getEventType();
    }

    /** @return the provider's delivery id, or empty */
    public @NonNull String getDeliveryId() {
        return event.getDeliveryId();
    }

    /** @return the repository, {@code owner/name} (or {@code PROJECT/slug} for Bitbucket Data Center), or empty */
    public @NonNull String getRepository() {
        return event.getRepository();
    }

    /** @return the full ref of a push, for example {@code refs/heads/main}, or empty */
    public @NonNull String getRef() {
        return event.getGitRef();
    }

    /** @return the commit at the head of the ref after a push, or empty */
    public @NonNull String getHead() {
        return event.getHead();
    }

    /** @return how the push changed {@link #getRef()} */
    public @NonNull RefChange getRefChange() {
        return switch (event.getRefChange()) {
            case REF_CHANGE_CREATED -> RefChange.CREATED;
            case REF_CHANGE_UPDATED -> RefChange.UPDATED;
            case REF_CHANGE_DELETED -> RefChange.DELETED;
            default -> RefChange.UNKNOWN;
        };
    }

    /** @return the repository's web, HTTPS clone and SSH clone URLs named in the payload, in that order; may be empty */
    public @NonNull List<String> getRepositoryUrls() {
        return Collections.unmodifiableList(new ArrayList<>(event.getRepositoryUrlsList()));
    }

    /** @return when jr-events accepted the webhook (epoch millis) */
    public long getReceivedMillis() {
        return event.getReceivedUnixMillis();
    }

    /** @return how many earlier pushes jr-events merged into this one (0 when none) */
    public int getCoalesced() {
        return event.getCoalesced();
    }

    /**
     * @param name a header name, any case
     * @return the first value of that header as received, or null
     */
    @CheckForNull
    public String getHeader(@NonNull String name) {
        String n = name.toLowerCase(Locale.ROOT);
        for (Header h : event.getHeadersList()) {
            if (h.getName().toLowerCase(Locale.ROOT).equals(n)) {
                return h.getValue();
            }
        }
        return null;
    }

    /** @return a copy of the request body exactly as the provider sent it */
    public @NonNull byte[] getPayload() {
        return event.getPayload().toByteArray();
    }

    @Override
    public String toString() {
        return getProvider() + " '" + getEventType() + "' #" + getSequence()
                + (getDeliveryId().isEmpty() ? "" : " (delivery " + getDeliveryId() + ")");
    }
}
