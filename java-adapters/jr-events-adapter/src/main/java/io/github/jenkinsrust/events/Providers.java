package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.events.v1.Provider;
import java.util.List;

/**
 * What the adapter knows about each SCM provider: the delivery id header (the same headers
 * jr-events reads, docs/components/events.md "Providers and signatures") and the endpoint path
 * configured for it. Nothing here is plugin-specific: the path is whatever the administrator
 * configured.
 */
final class Providers {

    /** Header the adapter adds to every forwarded request, so the stock-traffic filter skips it. */
    static final String FORWARDED_HEADER = "X-Jr-Events-Forwarded";

    /** The providers jr-events accepts, in display order. */
    static final List<Provider> ALL = List.of(Provider.PROVIDER_GITHUB, Provider.PROVIDER_GITLAB,
            Provider.PROVIDER_GITEA, Provider.PROVIDER_BITBUCKET);

    private Providers() {}

    /** @return a short lower-case name, for example {@code github} */
    static @NonNull String name(@NonNull Provider p) {
        return switch (p) {
            case PROVIDER_GITHUB -> "github";
            case PROVIDER_GITLAB -> "gitlab";
            case PROVIDER_GITEA -> "gitea";
            case PROVIDER_BITBUCKET -> "bitbucket";
            default -> "unknown";
        };
    }

    /**
     * @param p a provider
     * @return the request headers that carry its delivery id, most specific first
     */
    static @NonNull List<String> deliveryHeaders(@NonNull Provider p) {
        return switch (p) {
            case PROVIDER_GITHUB -> List.of("X-GitHub-Delivery");
            case PROVIDER_GITLAB -> List.of("X-Gitlab-Event-UUID");
            case PROVIDER_GITEA -> List.of("X-Gitea-Delivery");
            case PROVIDER_BITBUCKET -> List.of("X-Request-UUID", "X-Request-Id");
            default -> List.of();
        };
    }

    /**
     * @param cfg the configuration
     * @param p a provider
     * @return its endpoint path without a leading slash, or empty if none is configured
     */
    static @NonNull String path(@NonNull JrEventsConfiguration cfg, @NonNull Provider p) {
        return switch (p) {
            case PROVIDER_GITHUB -> cfg.getGithubPath();
            case PROVIDER_GITLAB -> cfg.getGitlabPath();
            case PROVIDER_GITEA -> cfg.getGiteaPath();
            case PROVIDER_BITBUCKET -> cfg.getBitbucketPath();
            default -> "";
        };
    }

    /**
     * Normalises an endpoint path: trimmed, no leading slash, a single trailing slash kept as
     * typed (some plugins answer only with it).
     *
     * @param path a path as typed
     * @return the normalised path, or empty
     */
    static @NonNull String normalisePath(@CheckForNull String path) {
        String p = path == null ? "" : path.trim();
        while (p.startsWith("/")) {
            p = p.substring(1);
        }
        return p;
    }

    /**
     * @param configured a normalised configured path
     * @param requestPath a request path relative to the context path, without a leading slash
     * @return whether the request is for that endpoint (same path, case-sensitive, ignoring a trailing slash)
     */
    static boolean matches(@NonNull String configured, @NonNull String requestPath) {
        if (configured.isEmpty()) {
            return false;
        }
        return strip(configured).equals(strip(requestPath));
    }

    private static String strip(String p) {
        String s = p;
        while (s.endsWith("/")) {
            s = s.substring(0, s.length() - 1);
        }
        return s;
    }
}
