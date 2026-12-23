package io.github.jenkinsrust.fingerprints;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.Util;
import hudson.model.Fingerprint;
import hudson.model.FreeStyleBuild;
import hudson.model.FreeStyleProject;
import hudson.model.Run;
import hudson.util.StreamTaskListener;
import io.github.jenkinsrust.proto.fingerprints.v1.JobUsage;
import io.github.jenkinsrust.proto.fingerprints.v1.Range;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import jenkins.fingerprints.FingerprintStorage;
import jenkins.fingerprints.GlobalFingerprintConfiguration;
import jenkins.model.Jenkins;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * The cleanup ({@code iterateAndCleanupFingerprints}) with {@link JrFingerprintStorage}: the same
 * result as the stock file storage on the same data, one {@code LoadBatch} per page instead of a
 * {@code Load} per record, and a safe fallback when batching is not available or fails mid-scan.
 */
@WithJenkins
class FingerprintCleanupTest {

    private JenkinsRule j;
    private FakeFingerprintService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeFingerprintService();
        fake.start();
        MigrationGuard.get().reset();
    }

    @AfterEach
    void tearDown() throws Exception {
        BatchReader.maxIds = 256;
        ShadowCopier.get().awaitIdle(10_000);
        fake.stop();
        FingerprintsConnection.get().close();
        MigrationGuard.get().reset();
    }

    private void enablePrimaryAndSelect() {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.PRIMARY);
        cfg.setEnabled(true);
        FingerprintsConnection.get().probe();
        assertTrue(FingerprintsConnection.get().isUp(), FingerprintsConnection.get().describeHealth());
        GlobalFingerprintConfiguration.get().setStorage(new JrFingerprintStorage());
        assertTrue(JrFingerprintStorage.isSelected());
    }

    private static String cleanup() {
        ByteArrayOutputStream log = new ByteArrayOutputStream();
        FingerprintStorage.get().iterateAndCleanupFingerprints(new StreamTaskListener(log, StandardCharsets.UTF_8));
        return log.toString(StandardCharsets.UTF_8);
    }

    private static int cleanedCount(String log) {
        Matcher m = Pattern.compile("Cleaned up (\\d+) records").matcher(log);
        assertTrue(m.find(), log);
        return Integer.parseInt(m.group(1));
    }

    private static String id(int prefix, int k) {
        return String.format(Locale.ROOT, "%02x%030x", prefix, k);
    }

    /** A record whose only usage is {@code job} builds {@code [1, 3)}. */
    private static io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint record(String id, String job) {
        return io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint.newBuilder()
                .setId(id).setTimestampMillis(1_600_000_000_000L).setFileName("f-" + id + ".jar")
                .addUsages(JobUsage.newBuilder().setJob(job).addRanges(Range.newBuilder().setStart(1).setEnd(3)))
                .build();
    }

    /** {@code n} records, every third one alive (on job {@code live}), the others dead. */
    private Map<String, Boolean> mixed(int n) throws Exception {
        j.buildAndAssertSuccess(j.createFreeStyleProject("live"));
        Map<String, Boolean> alive = new LinkedHashMap<>();
        for (int k = 0; k < n; k++) {
            String id = id(0xcc, k);
            boolean live = k % 3 == 0;
            fake.records.put(id, record(id, live ? "live" : "no-such-job"));
            alive.put(id, live);
        }
        return alive;
    }

    private void assertOutcome(Map<String, Boolean> alive) {
        for (Map.Entry<String, Boolean> e : alive.entrySet()) {
            assertEquals(e.getValue(), fake.records.containsKey(e.getKey()), e.getKey() + " kept iff alive");
        }
    }

    // ---------------------------------------------------------------- equivalence with stock

    /**
     * The same data cleaned by the stock file storage and by jr-fingerprints gives the same
     * fingerprints deleted, the same trimmed records, and the same count. Covers every branch of
     * core's {@code isAlive}, {@code trim} and {@code cleanFingerprint}: missing job, job without
     * builds, builds below the first one, kept builds, all-kept job, dead original build, deletion
     * blocked by a facet, non-blocking facet. jr-fingerprints answers every load from the batch.
     */
    @Test
    void cleanupMatchesTheStockStorageOnTheSameData() throws Exception {
        FreeStyleProject alive = j.createFreeStyleProject("alive");
        for (int i = 0; i < 6; i++) {
            j.buildAndAssertSuccess(alive);
        }
        FreeStyleProject allKept = j.createFreeStyleProject("all-kept");
        for (int i = 0; i < 2; i++) {
            j.buildAndAssertSuccess(allKept).keepLog(true);
        }
        FreeStyleProject emptied = j.createFreeStyleProject("emptied");
        for (int i = 0; i < 2; i++) {
            j.buildAndAssertSuccess(emptied);
        }
        String[] jobs = {alive.getFullName(), allKept.getFullName(), emptied.getFullName(), "gone"};
        int n = 72;
        // Both data sets are written by the stock storage, before builds are deleted, so originals
        // can point at builds that are gone later. 0xaa is cleaned by stock, 0xbb by jr-fingerprints.
        for (int prefix : new int[] {0xaa, 0xbb}) {
            for (int k = 0; k < n; k++) {
                create(prefix, k, jobs, alive, emptied);
            }
        }
        List<io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> jrData = new ArrayList<>();
        for (int k = 0; k < n; k++) {
            String id = id(0xbb, k);
            jrData.add(FingerprintRecords.encode(JrFingerprintStorage.fileStorage().load(id)));
            assertTrue(JrFingerprintStorage.stockFile(id).delete());
        }
        alive.getBuildByNumber(1).delete();
        alive.getBuildByNumber(2).delete();
        alive.getBuildByNumber(3).keepLog(true);
        alive.getBuildByNumber(5).keepLog(true);
        for (Run<?, ?> r : new ArrayList<>(emptied.getBuilds())) {
            r.delete();
        }

        String stockLog = cleanup();
        Map<Integer, io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> stock = new TreeMap<>();
        for (int k = 0; k < n; k++) {
            Fingerprint fp = JrFingerprintStorage.fileStorage().load(id(0xaa, k));
            if (fp != null) {
                stock.put(k, normalised(FingerprintRecords.encode(fp)));
            }
        }

        enablePrimaryAndSelect();
        for (io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r : jrData) {
            fake.records.put(r.getId(), r);
        }
        fake.pageSize = 10;
        String jrLog = cleanup();
        Map<Integer, io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> jr = new TreeMap<>();
        for (int k = 0; k < n; k++) {
            io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r = fake.records.get(id(0xbb, k));
            if (r != null) {
                jr.put(k, normalised(FingerprintRecords.encode(FingerprintRecords.decode(r))));
            }
        }

        assertTrue(stock.size() < n && !stock.isEmpty(), "the data set deletes some and keeps some: " + stock.size());
        assertEquals(stock.keySet(), jr.keySet(), "same fingerprints deleted\n" + stockLog + "\n" + jrLog);
        assertEquals(stock, jr, "same records after trimming");
        assertEquals(cleanedCount(stockLog), cleanedCount(jrLog), stockLog + "\n" + jrLog);
        assertTrue(cleanedCount(jrLog) > n - stock.size(), "some records were trimmed, not only deleted");
        assertEquals(0, fake.loads.get(), "every load answered from the batch");
        assertEquals((n + 9) / 10, fake.loadBatches.get(), "one LoadBatch per List page");
    }

    private static void create(int prefix, int k, String[] jobs, FreeStyleProject alive, FreeStyleProject emptied)
            throws IOException {
        Run<?, ?> original = switch (k % 4) {
            case 1 -> alive.getBuildByNumber(6);
            case 2 -> emptied.getBuildByNumber(1); // deleted later: a dead original
            default -> null;
        };
        Fingerprint fp = new Fingerprint(original, "f-" + k + ".jar", Util.fromHexString(id(prefix, k)));
        for (int u = 0; u < jobs.length; u++) {
            if (((k >> u) & 1) == 1) {
                int from = 1 + (k + u) % 5;
                fp.add(jobs[u], from);
                fp.add(jobs[u], from + 1 + (k % 3));
            }
        }
        if (k % 7 == 3) {
            fp.getPersistedFacets().add(new TestFacet(fp, 7L, "blocks-" + k, true));
        } else if (k % 7 == 5) {
            fp.getPersistedFacets().add(new TestFacet(fp, 8L, "plain-" + k, false));
        }
    }

    /**
     * The record without its id and creation time (the two data sets differ only there), so they
     * can be compared record by record.
     */
    private static io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint normalised(
            io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r) {
        return r.toBuilder().setId("").setTimestampMillis(0).build();
    }

    // ---------------------------------------------------------------- batching

    /** 600 records in pages of 100: six LoadBatch calls, no Load, no write for live records. */
    @Test
    void cleanupReadsAPageWithOneCall() throws Exception {
        Map<String, Boolean> alive = mixed(600);
        enablePrimaryAndSelect();
        fake.pageSize = 100;
        String log = cleanup();
        assertOutcome(alive);
        assertEquals(0, fake.loads.get(), "no per-record Load");
        assertEquals(6, fake.loadBatches.get());
        assertEquals(0, fake.saves.get(), "live records were not changed, so not saved");
        assertEquals(400, fake.deletes.get());
        assertEquals(400, cleanedCount(log));
    }

    /**
     * Page, request and response boundaries that do not line up (List pages of 7, requests of 3
     * ids, answers of 2): every id is processed exactly once, in order.
     */
    @Test
    void cleanupHandlesShortAnswersAndOddBoundaries() throws Exception {
        Map<String, Boolean> alive = mixed(50);
        enablePrimaryAndSelect();
        fake.pageSize = 7;
        BatchReader.maxIds = 3;
        fake.batchResultsPerCall = 2;
        String log = cleanup();
        assertOutcome(alive);
        assertEquals(0, fake.loads.get());
        long dead = alive.values().stream().filter(a -> !a).count();
        assertEquals(dead, fake.deletes.get(), "each dead record deleted exactly once");
        assertEquals(dead, cleanedCount(log));
        // 8 pages (7 × 7 + 1); a page of 7 takes 4 answers of at most 2.
        assertEquals(7 * 4 + 1, fake.loadBatches.get());
    }

    /** More ids per request than the service allows: refused once, then one Load per record. */
    @Test
    void cleanupFallsBackWhenTheServiceRefusesTheBatchSize() throws Exception {
        Map<String, Boolean> alive = mixed(30);
        enablePrimaryAndSelect();
        fake.pageSize = 10;
        fake.maxBatchIds = 5;
        String log = cleanup();
        assertOutcome(alive);
        assertEquals(1, fake.loadBatches.get(), "not asked again in the same run");
        assertTrue(fake.loads.get() >= 30, "per-record loads: " + fake.loads.get());
        assertTrue(log.contains("LoadBatch not usable (INVALID_ARGUMENT)"), log);
    }

    /** A service older than LoadBatch: the cleanup works as before, one Load per load. */
    @Test
    void cleanupWorksWithAServiceWithoutLoadBatch() throws Exception {
        Map<String, Boolean> alive = mixed(20);
        enablePrimaryAndSelect();
        fake.batchUnimplemented = true;
        String log = cleanup();
        assertOutcome(alive);
        assertTrue(fake.loads.get() >= 20, "per-record loads: " + fake.loads.get());
        assertTrue(log.contains("LoadBatch not usable (UNIMPLEMENTED)"), log);
        assertEquals(alive.values().stream().filter(a -> !a).count(), cleanedCount(log));
        // An older service is not a version mismatch: the batch call is an optimisation.
        assertEquals(null, FingerprintsConnection.get().serviceProblem());
    }

    // ---------------------------------------------------------------- failures

    /** A deadline on the second LoadBatch: the rest is read one record per call, same result. */
    @Test
    void deadlineMidScanFallsBackWithTheSameResult() throws Exception {
        Map<String, Boolean> alive = mixed(40);
        enablePrimaryAndSelect();
        fake.pageSize = 10;
        fake.failBatchCall = 2;
        String log = cleanup();
        assertOutcome(alive);
        assertEquals(2, fake.loadBatches.get(), "no LoadBatch after the failure");
        assertTrue(fake.loads.get() >= 30, "pages 2 to 4 read per record: " + fake.loads.get());
        assertTrue(log.contains("LoadBatch failed"), log);
        assertEquals(alive.values().stream().filter(a -> !a).count(), cleanedCount(log));
    }

    /**
     * jr-fingerprints goes down right after a batch was read: nothing is deleted or written on the
     * strength of the batch alone, every live record stays, and the cleanup ends with errors, not
     * an exception.
     */
    @Test
    void outageMidScanCorruptsNothing() throws Exception {
        Map<String, Boolean> alive = mixed(30);
        enablePrimaryAndSelect();
        fake.pageSize = 10;
        Map<String, io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint> before = new TreeMap<>(fake.records);
        fake.afterBatchRead = () -> fake.down = true;
        String log = cleanup();
        fake.down = false;
        assertEquals(1, fake.loadBatches.get());
        for (Map.Entry<String, Boolean> e : alive.entrySet()) {
            if (e.getValue()) {
                assertEquals(before.get(e.getKey()), fake.records.get(e.getKey()), "live record unchanged");
            }
        }
        assertEquals(0, fake.deletes.get(), "every delete failed while down");
        assertTrue(log.contains("Failed to process"), log);
        assertTrue(log.contains("Listing fingerprints in jr-fingerprints failed"), log);
    }

    /** A record the service can't read: reported per record (Load's error), the others cleaned. */
    @Test
    void unreadableRecordIsReportedAndTheRestCleaned() throws Exception {
        Map<String, Boolean> alive = mixed(9);
        enablePrimaryAndSelect();
        fake.pageSize = 100;
        String bad = id(0xcc, 4); // dead, but unreadable: must be left alone
        fake.unreadable.add(bad);
        String log = cleanup();
        alive.put(bad, true);
        assertOutcome(alive);
        assertEquals(1, fake.loadBatches.get());
        assertTrue(fake.loads.get() >= 1);
        assertTrue(log.contains("Failed to process " + bad), log);
    }

    /**
     * A save that ends after the batch read a record (here: a build starts using a dead
     * fingerprint) must win: the cleanup reads the record again instead of deleting the stale copy.
     * Without the write tracking in {@link ScanCache}, the fingerprint would be deleted and the
     * build's usage lost.
     */
    @Test
    void saveAfterTheBatchReadIsNotOverwrittenByTheStaleCopy() throws Exception {
        FreeStyleProject live = j.createFreeStyleProject("live");
        FreeStyleBuild b = j.buildAndAssertSuccess(live);
        enablePrimaryAndSelect();
        String id = id(0xdd, 1);
        fake.records.put(id, record(id, "no-such-job"));
        fake.afterBatchRead = () -> {
            fake.afterBatchRead = null;
            Thread t = new Thread(() -> {
                try {
                    Fingerprint fp = Jenkins.get().getFingerprintMap().getOrCreate(b, "late.jar", id);
                    fp.add(live.getFullName(), b.getNumber());
                } catch (IOException e) {
                    throw new IllegalStateException(e);
                }
            });
            t.start();
            try {
                t.join();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        };
        String log = cleanup();
        assertTrue(fake.records.containsKey(id), "the newer record is kept\n" + log);
        assertTrue(fake.records.get(id).getUsagesList().stream().anyMatch(u -> u.getJob().equals("live")));
    }

    // ---------------------------------------------------------------- sync

    /**
     * The sync's comparison (stock storage configured) reads the jr-fingerprints records in
     * batches: a run over 30 stock files that are all copied already makes one LoadBatch and no
     * Load, and still compares every record.
     */
    @Test
    void syncComparesWithOneBatchInsteadOfALoadPerFile() throws Exception {
        for (int k = 0; k < 30; k++) {
            new Fingerprint((Run<?, ?>) null, "s-" + k + ".jar", Util.fromHexString(id(0xee, k))).add("job", k + 1);
        }
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(Mode.VERIFY);
        cfg.setEnabled(true);
        FingerprintsConnection.get().probe();
        assertTrue(ShadowCopier.get().awaitIdle(30_000));
        FingerprintSync.Result first = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(30, first.stock, first.toString());
        assertEquals(30, first.copied + first.equal, first.toString());

        int loads = fake.loads.get();
        int batches = fake.loadBatches.get();
        FingerprintSync.Result second = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(30, second.equal, second.toString());
        assertEquals(0, second.copied + second.repaired + second.errors, second.toString());
        assertEquals(loads, fake.loads.get(), "no per-record Load");
        assertEquals(batches + 1, fake.loadBatches.get());

        // A copy changed behind the sync's back is still found, read again and repaired.
        String changed = id(0xee, 3);
        fake.records.put(changed, fake.records.get(changed).toBuilder().setFileName("changed").build());
        FingerprintSync.Result third = FingerprintSync.run(StreamTaskListener.fromStdout());
        assertEquals(1, third.repaired, third.toString());
        assertEquals("s-3.jar", fake.records.get(changed).getFileName());
    }
}
