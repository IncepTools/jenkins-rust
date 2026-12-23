package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import io.github.jenkinsrust.proto.logd.v1.BuildRef;
import io.github.jenkinsrust.proto.logd.v1.ReadRequest;
import io.github.jenkinsrust.proto.logd.v1.StatRequest;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * Optional: measures read latency through the adapter against a real jr-logd, the way the B5
 * {@code CTEXT} benchmark does. Skipped unless {@code -Djr.logd.address=localhost:7411} is given:
 * {@code make run-logd} then
 * {@code mvn test -Dtest=RealServiceLatencyTest -Djr.logd.address=localhost:7411}.
 *
 * <p>One Pipeline build writes a 1,600-line log (about 150 KB) in {@link Mode#PRIMARY}. Then, for
 * {@code jr.latency.seconds} (default 20), an open-loop load sends 20 {@code consoleText} requests
 * per second to the controller, and in parallel the test times the adapter's own calls on the
 * shared channel at 20 per second each: {@code Stat} (a control-plane call) and a 1 MiB-page
 * {@code Read} (a bulk read). It prints p50, p99 and max of each.
 *
 * <p>The assertion is the regression check for the constant ~45 ms p99 step found in the
 * 2026-12-20 comparison (Nagle on the service's accepted sockets, see {@code jr_common::grpc}):
 * with it, every {@code Read} of this log waits for a 40 ms delayed acknowledgement on Linux.
 */
@WithJenkins
class RealServiceLatencyTest {

    private static final int RATE_PER_SECOND = 20;

    @Test
    void consoleTextAndAdapterCallsStayFast(JenkinsRule j) throws Exception {
        String address = System.getProperty("jr.logd.address", "");
        assumeTrue(!address.isEmpty(), "set -Djr.logd.address to run against a real jr-logd");
        int seconds = Integer.getInteger("jr.latency.seconds", 20);
        TestTuning.fast();
        try {
            measure(j, address, seconds);
        } finally {
            TestTuning.restore();
        }
    }

    private static void measure(JenkinsRule j, String address, int seconds) throws Exception {

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress(address);
        cfg.setMode(Mode.PRIMARY);
        cfg.setAutoRollback(false);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
        assertTrue(LogdConnection.get().isUp(), LogdConnection.get().describeHealth());

        WorkflowJob p = j.createProject(WorkflowJob.class, "latency-" + System.nanoTime());
        p.setDefinition(new CpsFlowDefinition("""
                def sb = new StringBuilder()
                for (int i = 1; i <= 1600; i++) {
                  sb.append('\\u001B[32m[step]\\u001B[0m line ').append(i)
                    .append(' of the latency log, padded to a realistic console width ........\\n')
                }
                echo sb.toString()
                """, false));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        long end = System.currentTimeMillis() + 60_000;
        while (!LogdLogStorageFactoryProbe.isPrimary(b) && System.currentTimeMillis() < end) {
            Thread.sleep(100);
        }
        assertTrue(LogdLogStorageFactoryProbe.isPrimary(b), "the build must read through jr-logd");
        BuildRef ref = BuildRef.newBuilder().setJob(p.getFullName()).setNumber(b.getNumber()).build();
        long readsBefore = ShadowStats.get().readFallbacks.get();

        URI consoleText = URI.create(j.getURL() + b.getUrl() + "consoleText");
        HttpClient http = HttpClient.newBuilder().build();
        Supplier<Void> ctext = () -> {
            try {
                HttpResponse<byte[]> r = http.send(HttpRequest.newBuilder(consoleText).build(),
                        HttpResponse.BodyHandlers.ofByteArray());
                assertEquals(200, r.statusCode());
            } catch (Exception e) {
                throw new IllegalStateException(e);
            }
            return null;
        };
        Supplier<Void> stat = () -> {
            LogdConnection.get().blocking().stat(StatRequest.newBuilder().setBuild(ref).build());
            return null;
        };
        Supplier<Void> read = () -> {
            LogdConnection.get().blocking().read(ReadRequest.newBuilder().setBuild(ref)
                    .setLimit(ShadowSession.READ_PAGE_BYTES).build());
            return null;
        };

        // Warm-up: class loading, JIT, connection.
        for (int i = 0; i < 200; i++) {
            ctext.get();
            stat.get();
            read.get();
        }

        ScheduledExecutorService ticks = Executors.newScheduledThreadPool(3);
        ExecutorService workers = Executors.newFixedThreadPool(32);
        List<Double> ctextMs = Collections.synchronizedList(new ArrayList<>());
        List<Double> statMs = Collections.synchronizedList(new ArrayList<>());
        List<Double> readMs = Collections.synchronizedList(new ArrayList<>());
        List<Future<?>> all = Collections.synchronizedList(new ArrayList<>());
        long periodMicros = 1_000_000L / RATE_PER_SECOND;
        for (Object[] load : List.of(new Object[] {ctext, ctextMs}, new Object[] {stat, statMs},
                new Object[] {read, readMs})) {
            @SuppressWarnings("unchecked")
            Supplier<Void> call = (Supplier<Void>) load[0];
            @SuppressWarnings("unchecked")
            List<Double> into = (List<Double>) load[1];
            ticks.scheduleAtFixedRate(() -> all.add(workers.submit(() -> {
                long t = System.nanoTime();
                call.get();
                into.add((System.nanoTime() - t) / 1e6);
            })), 0, periodMicros, TimeUnit.MICROSECONDS);
        }
        Thread.sleep(TimeUnit.SECONDS.toMillis(seconds));
        ticks.shutdownNow();
        ticks.awaitTermination(10, TimeUnit.SECONDS);
        List<Future<?>> submitted;
        synchronized (all) {
            submitted = new ArrayList<>(all);
        }
        for (Future<?> f : submitted) {
            f.get(30, TimeUnit.SECONDS);
        }
        workers.shutdown();

        String ctextLine = summary("consoleText (HTTP)", ctextMs);
        String statLine = summary("adapter Stat", statMs);
        String readLine = summary("adapter Read 1 MiB page", readMs);
        System.out.println(ctextLine);
        System.out.println(statLine);
        System.out.println(readLine);
        System.out.println("service calls: " + LogdConnection.get().describeServiceCalls());
        assertEquals(readsBefore, ShadowStats.get().readFallbacks.get(), "no read may fall back to stock");

        // The Nagle defect made every Read of this log wait about 40 ms; the fixed service answers
        // in a few ms. 30 ms leaves room for a slow machine without hiding a 40 ms timer.
        assertTrue(percentile(readMs, 50) < 30, readLine);
        assertTrue(percentile(statMs, 50) < 30, statLine);
    }

    private static String summary(String what, List<Double> ms) {
        synchronized (ms) {
            return String.format(Locale.ROOT, "%-26s n=%5d  p50 %7.2f  p95 %7.2f  p99 %7.2f  max %7.2f ms", what,
                    ms.size(), percentile(ms, 50), percentile(ms, 95), percentile(ms, 99), percentile(ms, 100));
        }
    }

    /** Nearest-rank percentile. */
    private static double percentile(List<Double> ms, double pct) {
        List<Double> sorted;
        synchronized (ms) {
            sorted = new ArrayList<>(ms);
        }
        if (sorted.isEmpty()) {
            return Double.NaN;
        }
        Collections.sort(sorted);
        int rank = (int) Math.ceil(pct / 100.0 * sorted.size());
        return sorted.get(Math.max(0, Math.min(sorted.size() - 1, rank - 1)));
    }

    /** Whether a build's log storage reads through jr-logd. */
    static final class LogdLogStorageFactoryProbe {
        static boolean isPrimary(WorkflowRun b) {
            return org.jenkinsci.plugins.workflow.log.LogStorage.of(b.asFlowExecutionOwner())
                    instanceof PrimaryReadStorage;
        }
    }
}
