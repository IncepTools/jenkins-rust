package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionList;
import jenkins.scm.api.SCMEvent;
import jenkins.scm.api.SCMHeadEvent;
import jenkins.scm.api.SCMNavigatorEvent;
import jenkins.scm.api.SCMSourceEvent;

/**
 * Offers one webhook to the {@link NativeEventFactory} extensions and fires the first event built,
 * through scm-api's public {@code fireNow} methods. {@code fireNow} only queues the event on
 * scm-api's event executor, which runs the listeners as {@code SYSTEM}; it returns at once.
 *
 * <p>Uses scm-api classes: only {@link NativeDelivery} calls it, after checking that scm-api is
 * active.
 */
final class NativeDispatcher {

    private NativeDispatcher() {}

    static @NonNull NativeDelivery.Result dispatch(@NonNull NativeWebhook webhook) {
        for (NativeEventFactory f : ExtensionList.lookup(NativeEventFactory.class)) {
            String factory = f.getClass().getName();
            SCMEvent<?> event;
            try {
                event = f.create(webhook);
            } catch (RuntimeException e) {
                return new NativeDelivery.Result(NativeDelivery.Kind.FAILED, factory + " failed: " + e);
            }
            if (event == null) {
                continue;
            }
            try {
                if (event instanceof SCMHeadEvent<?> h) {
                    SCMHeadEvent.fireNow(h);
                } else if (event instanceof SCMSourceEvent<?> s) {
                    SCMSourceEvent.fireNow(s);
                } else if (event instanceof SCMNavigatorEvent<?> n) {
                    SCMNavigatorEvent.fireNow(n);
                } else {
                    return new NativeDelivery.Result(NativeDelivery.Kind.FAILED, factory + " built an "
                            + event.getClass().getName() + ", which is not an SCMHeadEvent, SCMSourceEvent or "
                            + "SCMNavigatorEvent");
                }
            } catch (RuntimeException e) {
                return new NativeDelivery.Result(NativeDelivery.Kind.FAILED, "firing the event of " + factory
                        + " failed: " + e);
            }
            return new NativeDelivery.Result(NativeDelivery.Kind.FIRED, factory + " fired "
                    + event.getClass().getSimpleName() + " " + event.getType());
        }
        return new NativeDelivery.Result(NativeDelivery.Kind.NOT_TAKEN, "no native event factory took it");
    }

    static int factoryCount() {
        return ExtensionList.lookup(NativeEventFactory.class).size();
    }
}
