package io.github.jenkinsrust.events;

import hudson.util.PluginServletFilter;
import io.github.jenkinsrust.proto.events.v1.Provider;
import jakarta.servlet.Filter;
import jakarta.servlet.FilterChain;
import jakarta.servlet.FilterConfig;
import jakarta.servlet.ServletException;
import jakarta.servlet.ServletRequest;
import jakarta.servlet.ServletResponse;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Counts the webhooks that reach the configured stock endpoints directly, so they can be compared
 * with what jr-events received ({@link ObservationLedger}), and so deliveries that bypass
 * jr-events while the adapter forwards are noticed (double builds).
 *
 * <p>Registered through core's public {@link PluginServletFilter} only while the adapter is active,
 * and removed when it is turned off. It reads the request method, path and delivery id header,
 * and the status the endpoint answered: it never reads the body, never changes the request or the
 * response, and always passes the request on. Requests the adapter forwarded itself carry
 * {@link Providers#FORWARDED_HEADER} and are counted separately.
 *
 * <p>A request the endpoint refused (status 400 or more) is not counted as a stock delivery: the
 * stock endpoints are public, and anyone can post to them with a made-up delivery id. It can still
 * pair with the copy jr-events received, but alone it is no discrepancy.
 */
final class StockWebhookFilter implements Filter {

    private static final Logger LOGGER = Logger.getLogger(StockWebhookFilter.class.getName());
    static final StockWebhookFilter INSTANCE = new StockWebhookFilter();

    private StockWebhookFilter() {}

    @Override
    public void init(FilterConfig filterConfig) {}

    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain)
            throws IOException, ServletException {
        chain.doFilter(request, response);
        // Judged after the endpoint answered: whether it accepted the request matters.
        try {
            if (request instanceof HttpServletRequest req && "POST".equals(req.getMethod())) {
                int status = response instanceof HttpServletResponse rsp ? rsp.getStatus() : 200;
                observe(req, status < 400);
            }
        } catch (RuntimeException e) {
            // Observation must never affect the request.
            LOGGER.log(Level.FINE, "jr-events stock webhook observation failed", e);
        }
    }

    private static void observe(HttpServletRequest req, boolean accepted) {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        if (!cfg.isActive()) {
            return;
        }
        String uri = req.getRequestURI();
        String ctx = req.getContextPath();
        if (uri == null) {
            return;
        }
        String path = ctx != null && uri.startsWith(ctx) ? uri.substring(ctx.length()) : uri;
        path = Providers.normalisePath(path);
        for (Provider p : Providers.ALL) {
            if (!Providers.matches(Providers.path(cfg, p), path)) {
                continue;
            }
            EventsStats stats = EventsStats.get();
            if (req.getHeader(Providers.FORWARDED_HEADER) != null) {
                stats.forwardedArrivals.incrementAndGet();
                return;
            }
            String id = "";
            for (String h : Providers.deliveryHeaders(p)) {
                String v = req.getHeader(h);
                if (v != null && !v.isBlank()) {
                    id = v.trim();
                    break;
                }
            }
            if (!accepted) {
                stats.stockRefused.incrementAndGet();
                ObservationLedger.get().recordStock(Providers.name(p), id, false, System.currentTimeMillis());
                return;
            }
            stats.stockArrivals.incrementAndGet();
            if (cfg.getEffectiveMode() != Mode.OBSERVE
                    && (stats.forwarded.get() > 0 || stats.nativeFired.get() > 0)) {
                stats.stockArrivalsWhileDelivering.incrementAndGet();
            }
            ObservationLedger.get().recordStock(Providers.name(p), id, true, System.currentTimeMillis());
            return;
        }
    }

    @Override
    public void destroy() {}

    /** Registers or removes the filter. Cheap; never does network I/O. */
    static void install(boolean on) {
        try {
            boolean has = PluginServletFilter.hasFilter(INSTANCE);
            if (on && !has) {
                PluginServletFilter.addFilter(INSTANCE);
            } else if (!on && has) {
                PluginServletFilter.removeFilter(INSTANCE);
            }
        } catch (ServletException | RuntimeException e) {
            LOGGER.log(Level.WARNING, "jr-events adapter: could not " + (on ? "register" : "remove")
                    + " the stock webhook observer; comparisons with the stock endpoints are unavailable", e);
        }
    }
}
