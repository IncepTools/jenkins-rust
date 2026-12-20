package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionPoint;
import jenkins.scm.api.SCMEvent;

/**
 * Builds the Jenkins SCM event for a webhook in Native mode ({@link Mode#NATIVE}), so the
 * controller skips the HTTP request, the signature check and the payload parsing of the SCM
 * plugin's endpoint.
 *
 * <p>An SCM event must match the event the SCM plugin's own endpoint would fire: the same
 * {@code SCMHead} and {@code SCMRevision} classes (scm-api compares heads by class), the same
 * {@code isMatch} rules for the plugin's {@code SCMSource} and {@code SCMNavigator}, the same
 * event type. That is plugin-specific, so this adapter ships no factory: a factory belongs next to
 * the SCM plugin it imitates (in that plugin, or in a small bridge plugin that depends on it).
 *
 * <p>Factories are asked in extension order; the first that returns an event wins. Returning
 * null is always safe: the adapter then forwards the original webhook to the configured endpoint,
 * exactly as in {@link Mode#DELIVER}. An exception counts as a failed delivery: the webhook is not
 * acknowledged, jr-events sends it again, and it counts toward automatic rollback to
 * {@link Mode#DELIVER}.
 *
 * <p>Called on the adapter's subscriber thread, one event at a time, with no Jenkins lock held.
 * Do no network I/O here; the event's listeners run later on scm-api's own event threads, as
 * {@code SYSTEM}.
 *
 * <p>Requires the scm-api plugin, which is an optional dependency of this adapter: implement this
 * only in a plugin that depends on scm-api.
 */
public abstract class NativeEventFactory implements ExtensionPoint {

    /**
     * @param webhook the webhook, signature already checked by jr-events
     * @return the event to fire: an {@code SCMHeadEvent}, {@code SCMSourceEvent} or
     *     {@code SCMNavigatorEvent}; or null to let the adapter forward the webhook instead
     */
    @CheckForNull
    public abstract SCMEvent<?> create(@NonNull NativeWebhook webhook);
}
