package io.github.jenkinsrust.artifacts;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.FilePath;
import hudson.Launcher;
import hudson.model.AbstractBuild;
import hudson.model.BuildListener;
import hudson.model.FreeStyleBuild;
import hudson.model.FreeStyleProject;
import hudson.tasks.ArtifactArchiver;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.net.ServerSocket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Locale;
import java.util.Random;
import java.util.concurrent.TimeUnit;
import jenkins.model.ArtifactManagerConfiguration;
import jenkins.model.StandardArtifactManager;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfSystemProperty;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.TestBuilder;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * Local benchmark of the B5 ARTGET page (bench/reports/2026-12-20-stock-vs-migrated-s.md): an HTTP
 * download of a 1 MiB artifact through Jenkins, from the stock archive and from a real jr-artifacts
 * process in {@code PRIMARY}, alternating, on one controller. Off unless
 * {@code -Djr.bench.artifacts.binary=/path/to/jr-artifacts} is given; see
 * docs/components/artifacts.md ("Read path performance") for the command. It asserts only that both
 * sides return the same bytes; the latencies are printed, not judged, because they depend on the
 * machine.
 */
@WithJenkins
@EnabledIfSystemProperty(named = "jr.bench.artifacts.binary", matches = ".+")
class ReadLatencyBenchTest {

    private static final int SIZE = 1024 * 1024;
    private static final int WARMUP = Integer.getInteger("jr.bench.artifacts.warmup", 200);
    private static final int ROUNDS = Integer.getInteger("jr.bench.artifacts.rounds", 500);

    @Test
    void oneMibDownloadStockVersusPrimary(JenkinsRule j) throws Exception {
        byte[] data = new byte[SIZE];
        new Random(1).nextBytes(data);
        Path dir = Files.createTempDirectory("jr-artifacts-bench");
        int grpcPort = freePort();
        Path config = dir.resolve("jr-artifacts.toml");
        Files.writeString(config, String.join("\n",
                "listen = \"127.0.0.1:" + freePort() + "\"",
                "grpc_listen = \"127.0.0.1:" + grpcPort + "\"",
                "data_dir = \"" + dir.resolve("data") + "\"",
                "upload_gc_interval_secs = 0",
                ""), StandardCharsets.UTF_8);
        Process service = new ProcessBuilder(System.getProperty("jr.bench.artifacts.binary"), "--config", config.toString())
                .redirectErrorStream(true)
                .redirectOutput(dir.resolve("service.log").toFile())
                .start();
        try {
            FreeStyleProject p = j.createFreeStyleProject("p");
            p.getBuildersList().add(new TestBuilder() {
                @Override
                public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                        throws InterruptedException, IOException {
                    FilePath ws = build.getWorkspace();
                    ws.child("a-1.bin").copyFrom(new ByteArrayInputStream(data));
                    return true;
                }
            });
            p.getPublishersList().add(new ArtifactArchiver("a-1.bin"));

            // Build 1: the adapter is not installed, so this is the stock artifact manager.
            FreeStyleBuild stock = j.buildAndAssertSuccess(p);
            assertInstanceOf(StandardArtifactManager.class, stock.getArtifactManager());

            // Build 2: archived to jr-artifacts and served from it.
            ArtifactManagerConfiguration.get().getArtifactManagerFactories().add(new JrArtifactManagerFactory());
            JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
            cfg.setAddress("127.0.0.1:" + grpcPort);
            cfg.setMode(Mode.PRIMARY);
            cfg.setAutoRollback(false);
            cfg.setEnabled(true);
            long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(30);
            do {
                ArtifactsConnection.get().probe();
                if (ArtifactsConnection.get().isUp()) {
                    break;
                }
                Thread.sleep(100);
            } while (System.nanoTime() < end);
            assertTrue(ArtifactsConnection.get().isUp(), ArtifactsConnection.get().describeHealth());
            FreeStyleBuild primary = j.buildAndAssertSuccess(p);
            end = System.nanoTime() + TimeUnit.SECONDS.toNanos(60);
            while (!(ShadowCopier.get().isIdle() && CopyState.read(primary.getRootDir()) != null
                    && CopyState.read(primary.getRootDir()).state == CopyState.State.VERIFIED)) {
                assertTrue(System.nanoTime() < end, "the copy was not verified: " + ArtifactsStats.get());
                Thread.sleep(50);
            }
            assertInstanceOf(RustVirtualFile.class, primary.getArtifactManager().root());

            HttpClient http = HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();
            URI stockUri = URI.create(j.getURL() + "job/p/" + stock.getNumber() + "/artifact/a-1.bin");
            URI primaryUri = URI.create(j.getURL() + "job/p/" + primary.getNumber() + "/artifact/a-1.bin");
            long reads = ArtifactsStats.get().getPrimaryReads();
            long fallbacks = ArtifactsStats.get().getReadFallbacks();
            for (int i = 0; i < WARMUP; i++) {
                assertArrayEquals(data, get(http, stockUri));
                assertArrayEquals(data, get(http, primaryUri));
            }
            // Back to back, then paced like B5 (one request every 50 ms, 20 per second), because an
            // idle gap between requests changes TCP behaviour (delayed ACKs, slow start after idle).
            for (long gapMillis : new long[] {0, 50}) {
                long[] s = new long[ROUNDS];
                long[] r = new long[ROUNDS];
                long next = System.nanoTime();
                for (int i = 0; i < ROUNDS; i++) {
                    // Alternate, so drift on the machine affects both sides alike.
                    next = pace(next, gapMillis);
                    long t0 = System.nanoTime();
                    get(http, stockUri);
                    s[i] = System.nanoTime() - t0;
                    next = pace(next, gapMillis);
                    long t1 = System.nanoTime();
                    get(http, primaryUri);
                    r[i] = System.nanoTime() - t1;
                }
                String mode = gapMillis == 0 ? "back-to-back" : "one every " + gapMillis + " ms";
                System.out.println(line("stock  ", mode, s));
                System.out.println(line("primary", mode, r));
            }
            assertEquals(reads + WARMUP + 2L * ROUNDS, ArtifactsStats.get().getPrimaryReads(),
                    "every adapter download read jr-artifacts");
            assertEquals(fallbacks, ArtifactsStats.get().getReadFallbacks(), "no read fell back to stock");
        } finally {
            service.destroy();
            if (!service.waitFor(10, TimeUnit.SECONDS)) {
                service.destroyForcibly();
            }
        }
    }

    private static byte[] get(HttpClient http, URI uri) throws IOException, InterruptedException {
        HttpResponse<byte[]> rsp = http.send(HttpRequest.newBuilder(uri).build(), HttpResponse.BodyHandlers.ofByteArray());
        assertEquals(200, rsp.statusCode(), uri::toString);
        return rsp.body();
    }

    /** Sleeps until {@code next}, then returns the time of the request after it. */
    private static long pace(long next, long gapMillis) throws InterruptedException {
        long wait = next - System.nanoTime();
        if (wait > 0) {
            TimeUnit.NANOSECONDS.sleep(wait);
        }
        return Math.max(next, System.nanoTime()) + TimeUnit.MILLISECONDS.toNanos(gapMillis);
    }

    private static String line(String side, String mode, long[] nanos) {
        long[] sorted = nanos.clone();
        Arrays.sort(sorted);
        return String.format(Locale.ROOT, "ARTGET 1 MiB %s %s n=%d p50 %.2f ms  p90 %.2f ms  p99 %.2f ms  max %.2f ms",
                side, mode, sorted.length, ms(sorted, 0.50), ms(sorted, 0.90), ms(sorted, 0.99), ms(sorted, 1.0));
    }

    private static double ms(long[] sorted, double p) {
        return sorted[(int) Math.round((sorted.length - 1) * p)] / 1e6;
    }

    private static int freePort() throws IOException {
        try (ServerSocket s = new ServerSocket(0)) {
            return s.getLocalPort();
        }
    }
}
