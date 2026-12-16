package io.github.jenkinsrust.logd;

/** Short timings for tests, and a clean rollback window per test. */
final class TestTuning {

    private static final long BATCH = ShadowSession.batchMillis;
    private static final long RETRY = ShadowSession.spillRetryMillis;
    private static final long WAIT = ShadowSession.spillMaxWaitMillis;
    private static final long SPILL = ShadowSession.maxSpillBytes;

    private TestTuning() {}

    static void fast() {
        ShadowSession.batchMillis = 100;
        ShadowSession.spillRetryMillis = 200;
        ShadowSession.spillMaxWaitMillis = 2000;
        MigrationGuard.get().reset();
    }

    static void restore() {
        ShadowSession.batchMillis = BATCH;
        ShadowSession.spillRetryMillis = RETRY;
        ShadowSession.spillMaxWaitMillis = WAIT;
        ShadowSession.maxSpillBytes = SPILL;
        MigrationGuard.get().reset();
    }
}
