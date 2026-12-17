package io.github.jenkinsrust.common;

/** Health of a service as last observed by an adapter's probe. */
public enum ServiceHealth {
    /** Not probed yet, or the adapter is off. */
    UNKNOWN,
    /** Reachable, serving, and compatible. */
    UP,
    /** Not reachable, not serving, or the channel settings can't be used. */
    DOWN,
    /** Reachable, but fails the minimum-version check (docs/03-architecture.md §3.4). */
    INCOMPATIBLE
}
