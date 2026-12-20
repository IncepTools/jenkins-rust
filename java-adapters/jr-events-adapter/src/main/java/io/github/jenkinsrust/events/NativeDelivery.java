package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.PluginWrapper;
import io.github.jenkinsrust.proto.events.v1.Event;
import jenkins.model.Jenkins;

/**
 * Native mode's entry point for the subscriber: checks that scm-api is active and hands the event
 * to {@link NativeDispatcher}. Nothing in this class names an scm-api type, so the adapter loads
 * and runs without scm-api (an optional dependency); {@link NativeDispatcher} is loaded only after
 * the check.
 */
final class NativeDelivery {

    /** Short name of the scm-api plugin. */
    static final String SCM_API = "scm-api";

    private NativeDelivery() {}

    /** What happened to one event. */
    enum Kind {
        /** A factory built an SCM event and it was fired: acknowledge the webhook. */
        FIRED,
        /** No factory took the event: forward it as in Deliver. */
        NOT_TAKEN,
        /** scm-api is not active: forward it as in Deliver. */
        UNAVAILABLE,
        /** A factory or the firing failed: do not acknowledge; jr-events sends it again. */
        FAILED
    }

    /**
     * @param kind the outcome
     * @param detail what happened, for logs and the status page
     */
    record Result(@NonNull Kind kind, @NonNull String detail) {}

    /** @return whether the scm-api plugin is installed and active */
    static boolean available() {
        Jenkins j = Jenkins.getInstanceOrNull();
        PluginWrapper w = j == null ? null : j.getPluginManager().getPlugin(SCM_API);
        return w != null && w.isActive();
    }

    /**
     * @param event an event meant for delivery
     * @return the outcome; never throws for a factory's failure
     */
    static @NonNull Result deliver(@NonNull Event event) {
        if (!available()) {
            return new Result(Kind.UNAVAILABLE, "the scm-api plugin is not installed or not active");
        }
        return NativeDispatcher.dispatch(new NativeWebhook(event));
    }

    /** @return the number of installed {@link NativeEventFactory} extensions, or -1 without scm-api */
    static int factoryCount() {
        return available() ? NativeDispatcher.factoryCount() : -1;
    }
}
