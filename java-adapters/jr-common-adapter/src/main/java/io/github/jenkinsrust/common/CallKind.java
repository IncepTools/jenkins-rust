package io.github.jenkinsrust.common;

/**
 * How a gRPC call's time is judged by the p99 latency rollback trigger (docs/10-migration-plan.md
 * §10.3). Each kind has its own budget and its own window, so a slow kind never hides behind a
 * fast one and a bulk read is never judged by the budget of a small call.
 */
public enum CallKind {
    /**
     * A small unary call whose time does not grow with the data (for example {@code Stat},
     * {@code Open}, {@code List}, {@code Load}). The sample is the whole call, from start until the
     * answer is complete. Judged against {@code latencyBudgetMillis}.
     */
    CONTROL,
    /**
     * A bulk read that returns data in messages of at most one page or chunk (for example jr-logd
     * {@code Read} of a 1 MiB page, or a streamed artifact read). The sample is the time to the
     * <b>first</b> response message, so it covers the service's lookup and one page, and does not
     * grow with the size of the file. Judged against {@code bulkLatencyBudgetMillis}.
     */
    BULK,
    /**
     * Not a latency sample: writes whose time grows with the data the adapter sends (for example
     * {@code Append}), and long-lived streams that wait for new data ({@code Tail},
     * {@code Subscribe}). Still counted for the error rate.
     */
    UNTIMED
}
