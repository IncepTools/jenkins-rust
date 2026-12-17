package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.events.v1.Event;
import io.github.jenkinsrust.proto.events.v1.Header;
import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.Locale;
import java.util.Set;

/**
 * Re-posts one event to an SCM plugin's webhook endpoint ("Forward" mode of
 * docs/components/events.md): the original body byte for byte and the headers jr-events kept
 * (content type, event type, delivery id, signature), so the plugin checks the signature and
 * handles the webhook exactly as if the provider had sent it.
 *
 * <p>Only the endpoint's public HTTP interface is used; nothing plugin-specific. Redirects are not
 * followed (a redirect could send the payload elsewhere): they count as a rejection. Every request
 * has a timeout. Called on the subscriber thread only, never while a Jenkins lock is held.
 */
final class EventForwarder {

    /** Headers the HTTP client sets itself or refuses, and hop-by-hop headers. */
    private static final Set<String> SKIPPED = Set.of("connection", "content-length", "expect", "host", "upgrade",
            "keep-alive", "te", "trailer", "transfer-encoding", "proxy-authorization", "proxy-connection",
            "x-gitlab-token", Providers.FORWARDED_HEADER.toLowerCase(Locale.ROOT));

    private static volatile HttpClient client;

    private EventForwarder() {}

    /**
     * The outcome of one forward.
     *
     * @param status HTTP status, or 0 when no answer arrived
     * @param error why no answer arrived, or null
     */
    record Result(int status, @CheckForNull String error) {
        boolean accepted() {
            return status >= 200 && status < 300;
        }

        boolean rejected() {
            return status != 0 && !accepted();
        }
    }

    private static HttpClient client() {
        HttpClient c = client;
        if (c == null) {
            synchronized (EventForwarder.class) {
                c = client;
                if (c == null) {
                    c = HttpClient.newBuilder()
                            .connectTimeout(Duration.ofSeconds(10))
                            .followRedirects(HttpClient.Redirect.NEVER)
                            // No cleartext HTTP/2 upgrade attempt: plain HTTP/1.1, as providers send.
                            .version(HttpClient.Version.HTTP_1_1)
                            .build();
                    client = c;
                }
            }
        }
        return c;
    }

    /**
     * Posts the event.
     *
     * @param event the event
     * @param url the endpoint
     * @param gitlabToken the GitLab token to add as {@code X-Gitlab-Token}, or null
     * @param timeout timeout of the whole request
     * @return the outcome; never throws for network problems
     * @throws InterruptedException if the thread was interrupted while waiting
     */
    static @NonNull Result forward(@NonNull Event event, @NonNull URI url, @CheckForNull String gitlabToken,
            @NonNull Duration timeout) throws InterruptedException {
        HttpRequest.Builder b = HttpRequest.newBuilder(url)
                .timeout(timeout)
                .POST(HttpRequest.BodyPublishers.ofByteArray(event.getPayload().toByteArray()));
        for (Header h : event.getHeadersList()) {
            if (SKIPPED.contains(h.getName().toLowerCase(Locale.ROOT))) {
                continue;
            }
            try {
                b.header(h.getName(), h.getValue());
            } catch (IllegalArgumentException e) {
                // A header the HTTP client can't send (invalid name or value): the plugin will
                // judge the request without it, as with a proxy that drops it.
            }
        }
        if (gitlabToken != null) {
            b.header("X-Gitlab-Token", gitlabToken);
        }
        b.header(Providers.FORWARDED_HEADER, event.getSequence() + "/" + event.getDeliveryAttempt());
        try {
            HttpResponse<Void> r = client().send(b.build(), HttpResponse.BodyHandlers.discarding());
            return new Result(r.statusCode(), null);
        } catch (IOException e) {
            return new Result(0, e.getClass().getSimpleName() + ": " + e.getMessage());
        }
    }
}
