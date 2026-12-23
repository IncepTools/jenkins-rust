package io.github.jenkinsrust.fingerprints;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.util.StreamTaskListener;
import io.github.jenkinsrust.proto.fingerprints.v1.JobUsage;
import io.github.jenkinsrust.proto.fingerprints.v1.Range;
import io.github.jenkinsrust.proto.fingerprints.v1.SaveRequest;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.management.ManagementFactory;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import jenkins.fingerprints.FingerprintStorage;
import jenkins.fingerprints.GlobalFingerprintConfiguration;
import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * Local measurement of the fingerprint cleanup (B7 shape: every record points at an existing
 * build, so each is loaded, trimmed to no change and kept). Not part of the normal test run (the
 * class name does not end in {@code Test}); it runs only when
 * {@code -Djr.cleanupBench.grpc=host:port} names a real jr-fingerprints and
 * {@code -Djr.cleanupBench.http=host:port} its HTTP port (for the RPC counters). Records per side:
 * {@code -Djr.cleanupBench.records} (default 10,000); runs per side: {@code -Djr.cleanupBench.runs}
 * (default 3).
 *
 * <p>Three sides, each on its own fresh set of ids, {@code RUNS} runs each: the stock file storage,
 * jr-fingerprints one {@code Load} per load (as before {@code LoadBatch}), and jr-fingerprints
 * batched. Run 1 starts with core's in-memory fingerprint map cold for that set; runs 2 and 3 find
 * it warm, so core's second load per record ({@code Jenkins._getFingerprint}) is skipped. Time is
 * wall-clock of {@code iterateAndCleanupFingerprints}; CPU is the whole controller JVM's process CPU
 * over the same interval. Writes {@code target/cleanup-bench.txt}.
 */
@WithJenkins
class FingerprintCleanupBenchmark {

    private static final int RUNS = Integer.getInteger("jr.cleanupBench.runs", 3);

    @Test
    void measure(JenkinsRule j) throws Exception {
        String grpc = System.getProperty("jr.cleanupBench.grpc");
        String http = System.getProperty("jr.cleanupBench.http");
        Assumptions.assumeTrue(grpc != null && http != null, "set -Djr.cleanupBench.grpc and -Djr.cleanupBench.http");
        int n = Integer.getInteger("jr.cleanupBench.records", 10_000);
        j.buildAndAssertSuccess(j.createFreeStyleProject("bench"));
        j.buildAndAssertSuccess(j.jenkins.getItemByFullName("bench", hudson.model.FreeStyleProject.class));

        StringBuilder out = new StringBuilder();
        out.append(String.format(Locale.ROOT, "records per side: %d; runs: %d; JVM: %s; cores: %d%n", n, RUNS,
                System.getProperty("java.vm.version"), Runtime.getRuntime().availableProcessors()));
        out.append("side | run | time ms | controller CPU ms | Load RPCs | LoadBatch RPCs | cleaned\n");

        // Stock file storage.
        for (int k = 0; k < n; k++) {
            JrFingerprintStorage.fileStorage().save(FingerprintRecords.decode(record(id(0xa0, k))));
        }
        measureSide(out, "stock", http, n);

        // jr-fingerprints. Its data is loaded with Save before the timed runs.
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setAddress(grpc);
        cfg.setMode(Mode.PRIMARY);
        cfg.setEnabled(true);
        FingerprintsConnection.get().probe();
        assertTrue(FingerprintsConnection.get().isUp(), FingerprintsConnection.get().describeHealth());
        // Stock files of the first side would be listed by core's file cleanup only; move them away
        // so core's lazy migration never touches them during the jr runs.
        Path stockDir = j.jenkins.getRootDir().toPath().resolve("fingerprints");
        Files.move(stockDir, j.jenkins.getRootDir().toPath().resolve("fingerprints-stock-side"));
        GlobalFingerprintConfiguration.get().setStorage(new JrFingerprintStorage());
        for (int prefix : new int[] {0xb0, 0xc0}) {
            for (int k = 0; k < n; k++) {
                FingerprintsConnection.get().blocking()
                        .save(SaveRequest.newBuilder().setFingerprint(record(id(prefix, k))).build());
            }
        }
        // Each jr side must list only its own ids: the other set is parked under a third prefix
        // range by deleting and re-saving between sides.
        List<io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> batchedSet = new ArrayList<>();
        for (int k = 0; k < n; k++) {
            batchedSet.add(record(id(0xc0, k)));
            FingerprintsConnection.get().blocking().delete(
                    io.github.jenkinsrust.proto.fingerprints.v1.DeleteRequest.newBuilder().setId(id(0xc0, k)).build());
        }
        BatchReader.batching = false;
        try {
            measureSide(out, "jr, Load per load", http, n);
        } finally {
            BatchReader.batching = true;
        }
        for (int k = 0; k < n; k++) {
            FingerprintsConnection.get().blocking().delete(
                    io.github.jenkinsrust.proto.fingerprints.v1.DeleteRequest.newBuilder().setId(id(0xb0, k)).build());
        }
        for (io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r : batchedSet) {
            FingerprintsConnection.get().blocking().save(SaveRequest.newBuilder().setFingerprint(r).build());
        }
        measureSide(out, "jr, LoadBatch", http, n);

        System.out.print(out);
        Path report = Path.of("target", "cleanup-bench.txt");
        Files.writeString(report, out.toString(), StandardCharsets.UTF_8);
    }

    private static void measureSide(StringBuilder out, String side, String http, int n) throws IOException {
        for (int run = 1; run <= RUNS; run++) {
            long loads = counter(http, "load");
            long batches = counter(http, "load_batch");
            long cpu0 = processCpuNanos();
            long t0 = System.nanoTime();
            ByteArrayOutputStream log = new ByteArrayOutputStream();
            FingerprintStorage.get().iterateAndCleanupFingerprints(new StreamTaskListener(log, StandardCharsets.UTF_8));
            long wall = System.nanoTime() - t0;
            long cpu = processCpuNanos() - cpu0;
            String text = log.toString(StandardCharsets.UTF_8);
            Matcher m = Pattern.compile("Cleaned up (\\d+) records").matcher(text);
            assertTrue(m.find(), text);
            assertEquals(0, Integer.parseInt(m.group(1)), "B7 shape: nothing to clean\n" + text);
            assertTrue(!text.contains("Failed"), text);
            out.append(String.format(Locale.ROOT, "%s | %d | %d | %d | %d | %d | %s%n", side, run, wall / 1_000_000,
                    cpu / 1_000_000, counter(http, "load") - loads, counter(http, "load_batch") - batches, m.group(1)));
        }
    }

    private static long processCpuNanos() {
        return ((com.sun.management.OperatingSystemMXBean) ManagementFactory.getOperatingSystemMXBean()).getProcessCpuTime();
    }

    private static long counter(String http, String method) throws IOException {
        String metrics;
        try (InputStream in = URI.create("http://" + http + "/metrics").toURL().openStream()) {
            metrics = new String(in.readAllBytes(), StandardCharsets.UTF_8);
        }
        Matcher m = Pattern.compile("jr_fingerprints_rpc_requests_total\\{method=\"" + method + "\"\\} (\\d+)")
                .matcher(metrics);
        return m.find() ? Long.parseLong(m.group(1)) : 0;
    }

    private static String id(int prefix, int k) {
        return String.format(Locale.ROOT, "%02x%030x", prefix, k);
    }

    private static io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint record(String id) {
        return io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint.newBuilder()
                .setId(id).setTimestampMillis(1_600_000_000_000L).setFileName("lib-" + id.substring(26) + ".jar")
                .addUsages(JobUsage.newBuilder().setJob("bench").addRanges(Range.newBuilder().setStart(1).setEnd(3)))
                .build();
    }
}
