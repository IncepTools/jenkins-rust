package io.github.jenkinsrust.artifacts;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.ExtensionList;
import hudson.FilePath;
import hudson.Launcher;
import hudson.model.AbstractBuild;
import hudson.model.BuildListener;
import hudson.model.FreeStyleBuild;
import hudson.model.FreeStyleProject;
import hudson.model.Label;
import hudson.model.Run;
import hudson.tasks.ArtifactArchiver;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.SortedMap;
import java.util.TreeMap;
import java.util.function.BooleanSupplier;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;
import jenkins.model.ArtifactManagerConfiguration;
import jenkins.model.StandardArtifactManager;
import jenkins.util.VirtualFile;
import org.htmlunit.Page;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.TestBuilder;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

@WithJenkins
class ArtifactsAdapterTest {

    /** Spans several Upload messages (256 KiB in the fake) and several Read windows (4 MiB). */
    private static final byte[] BIG = new byte[2 * RangedReadInputStream.WINDOW + 1024 * 1024 + 17];

    static {
        new Random(42).nextBytes(BIG);
    }

    private static final List<String> PATHS = List.of("a.txt", "dir/b.bin", "dir/sub/c.txt", "empty.txt",
            "late.txt", "unicode-é.txt");

    private JenkinsRule j;
    private FakeArtifactService fake;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        fake = new FakeArtifactService();
        fake.start();
        ArtifactsMigrationGuard.get().reset();
        ShadowCopier.get().resetForTests();
        j.createOnlineSlave(Label.get("remote"));
    }

    @AfterEach
    void tearDown() throws Exception {
        await("background work", () -> ShadowCopier.get().isIdle());
        fake.stop();
        ArtifactsConnection.get().close();
        ArtifactsMigrationGuard.get().reset();
        ShadowCopier.get().resetForTests();
    }

    private void list() throws IOException {
        ArtifactManagerConfiguration amc = ArtifactManagerConfiguration.get();
        if (amc.getArtifactManagerFactories().get(JrArtifactManagerFactory.class) == null) {
            amc.getArtifactManagerFactories().add(new JrArtifactManagerFactory());
        }
    }

    private void enable(Mode mode) throws IOException {
        list();
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setMode(mode);
        cfg.setEnabled(true);
        ArtifactsConnection.get().probe();
        assertTrue(ArtifactsConnection.get().isUp(), ArtifactsConnection.get().describeHealth());
    }

    /**
     * Runs on the agent: writes the files, archives two of them in an early archive() call (as a
     * Pipeline with two archiveArtifacts steps would), changes one, and lets the publisher archive
     * the rest. The second archive of a.txt must replace the first.
     */
    private FreeStyleProject job() throws Exception {
        FreeStyleProject p = j.createFreeStyleProject("p");
        p.setAssignedLabel(Label.get("remote"));
        p.getBuildersList().add(new TestBuilder() {
            @Override
            public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                    throws InterruptedException, IOException {
                FilePath ws = build.getWorkspace();
                ws.child("a.txt").write("first version", "UTF-8");
                ws.child("late.txt").write("archived early", "UTF-8");
                build.pickArtifactManager().archive(ws, launcher, listener, Map.of("a.txt", "a.txt", "late.txt", "late.txt"));
                ws.child("a.txt").write("second version", "UTF-8");
                ws.child("dir/b.bin").copyFrom(new ByteArrayInputStream(BIG));
                ws.child("dir/sub/c.txt").write("nested\n", "UTF-8");
                ws.child("empty.txt").write("", "UTF-8");
                ws.child("unicode-é.txt").write("été", "UTF-8");
                return true;
            }
        });
        p.getPublishersList().add(new ArtifactArchiver("a.txt,dir/**,empty.txt,unicode-*.txt"));
        return p;
    }

    private static void await(String what, BooleanSupplier cond) throws InterruptedException {
        long end = System.currentTimeMillis() + 60_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; stats: " + ArtifactsStats.get());
            }
            Thread.sleep(50);
        }
    }

    private FreeStyleBuild buildAndSettle(FreeStyleProject p) throws Exception {
        FreeStyleBuild b = j.buildAndAssertSuccess(p);
        await("copy and verification", () -> ShadowCopier.get().isIdle()
                && (CopyState.read(b.getRootDir()) == null || CopyState.read(b.getRootDir()).state != CopyState.State.COPYING));
        return b;
    }

    private static CopyState.State state(Run<?, ?> b) {
        CopyState s = CopyState.read(b.getRootDir());
        return s == null ? null : s.state;
    }

    private static SortedMap<String, byte[]> contents(VirtualFile root) throws IOException {
        SortedMap<String, byte[]> out = new TreeMap<>();
        walk(root, "", out);
        return out;
    }

    private static void walk(VirtualFile dir, String prefix, SortedMap<String, byte[]> out) throws IOException {
        for (VirtualFile c : dir.list()) {
            if (c.isFile()) {
                try (InputStream in = c.open()) {
                    byte[] bytes = in.readAllBytes();
                    assertEquals(bytes.length, c.length(), "length of " + prefix + c.getName());
                    out.put(prefix + c.getName(), bytes);
                }
            } else if (c.isDirectory()) {
                walk(c, prefix + c.getName() + "/", out);
            }
        }
    }

    private static void assertSameContents(SortedMap<String, byte[]> expected, SortedMap<String, byte[]> actual) {
        assertEquals(expected.keySet(), actual.keySet());
        for (String k : expected.keySet()) {
            assertArrayEquals(expected.get(k), actual.get(k), k);
        }
    }

    private static List<String> artifactPaths(Run<?, ?> b) {
        List<String> out = new ArrayList<>();
        for (Run<?, ?>.Artifact a : b.getArtifacts()) {
            out.add(a.relativePath + " " + a.getFileSize());
        }
        return out;
    }

    private static String buildXml(Run<?, ?> b) throws IOException {
        return Files.readString(new File(b.getRootDir(), "build.xml").toPath(), StandardCharsets.UTF_8);
    }

    private static SortedMap<String, byte[]> unzip(byte[] zip) throws IOException {
        SortedMap<String, byte[]> out = new TreeMap<>();
        try (ZipInputStream z = new ZipInputStream(new ByteArrayInputStream(zip), StandardCharsets.UTF_8)) {
            for (ZipEntry e; (e = z.getNextEntry()) != null;) {
                out.put(e.getName(), z.readAllBytes());
            }
        }
        return out;
    }

    private byte[] download(Run<?, ?> b, String rel, String contentType) throws Exception {
        try (JenkinsRule.WebClient wc = j.createWebClient()) {
            Page page = wc.goTo(b.getUrl() + "artifact/" + rel, contentType);
            try (InputStream in = page.getWebResponse().getContentAsStream()) {
                return in.readAllBytes();
            }
        }
    }

    // ------------------------------------------------------------------ disabled = stock

    @Test
    void disabledByDefaultIsStock() throws Exception {
        assertFalse(JrArtifactsConfiguration.get().isEnabled(), "off by default");
        assertFalse(JrArtifactsConfiguration.get().isFactoryListed(), "not listed by default");
        FreeStyleBuild b = j.buildAndAssertSuccess(job());
        assertInstanceOf(StandardArtifactManager.class, b.getArtifactManager());
        assertFalse(buildXml(b).contains("artifactManager"), "nothing recorded in build.xml");
        assertFalse(new File(b.getRootDir(), CopyState.FILE_NAME).exists());
        assertEquals(PATHS.size(), b.getArtifacts().size());
        assertEquals("second version", new String(b.getArtifactManager().root().child("a.txt").open().readAllBytes(), StandardCharsets.UTF_8));
        assertTrue(fake.builds.isEmpty(), "nothing sent while disabled");
        assertEquals(0, fake.uploads.get());
    }

    @Test
    void listedButDisabledIsStock() throws Exception {
        list();
        JrArtifactsConfiguration.get().setAddress(fake.name);
        FreeStyleBuild b = j.buildAndAssertSuccess(job());
        assertInstanceOf(StandardArtifactManager.class, b.getArtifactManager());
        assertEquals(0, fake.uploads.get());
    }

    @Test
    void enabledButNotListedIsStock() throws Exception {
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        cfg.setAddress(fake.name);
        cfg.setEnabled(true);
        ArtifactsConnection.get().probe();
        FreeStyleBuild b = j.buildAndAssertSuccess(job());
        assertInstanceOf(StandardArtifactManager.class, b.getArtifactManager());
        assertEquals(0, fake.uploads.get());
    }

    @Test
    void serviceDownAtStartIsStock() throws Exception {
        enable(Mode.PRIMARY);
        fake.down = true;
        ArtifactsConnection.get().probe();
        long before = ArtifactsStats.get().getStockFallbacks();
        FreeStyleBuild b = j.buildAndAssertSuccess(job());
        assertInstanceOf(StandardArtifactManager.class, b.getArtifactManager());
        // Core asks the factories at each archive step until one claims the build: two steps here.
        assertEquals(before + 2, ArtifactsStats.get().getStockFallbacks());
        assertFalse(buildXml(b).contains("artifactManager"));
    }

    // ------------------------------------------------------------------ stage 1

    @Test
    void shadowCopiesFromAgentBuildAndServesStock() throws Exception {
        FreeStyleProject p = job();
        FreeStyleBuild stockBuild = j.buildAndAssertSuccess(p);

        enable(Mode.SHADOW);
        long matched = ArtifactsStats.get().getMatched();
        FreeStyleBuild b = buildAndSettle(p);
        assertInstanceOf(JrArtifactManager.class, b.getArtifactManager());
        assertEquals(CopyState.State.VERIFIED, state(b));
        assertEquals(matched + 1, ArtifactsStats.get().getMatched());

        // jr-artifacts holds exactly the stock archive; the later archive of a.txt replaced the first.
        VirtualFile stockRoot = new StandardArtifactManager(b).root();
        SortedMap<String, byte[]> stock = contents(stockRoot);
        assertEquals(PATHS, List.copyOf(stock.keySet()));
        assertEquals(PATHS, fake.pathsOf("p", b.getNumber()));
        for (String path : PATHS) {
            assertArrayEquals(stock.get(path), fake.bytesOf("p", b.getNumber(), path), path);
        }
        assertEquals("second version", new String(fake.bytesOf("p", b.getNumber(), "a.txt"), StandardCharsets.UTF_8));

        // Users see the stock archive: the same kind of object, the same listing as a stock build.
        assertSame(stockRoot.getClass(), b.getArtifactManager().root().getClass());
        assertEquals(artifactPaths(stockBuild), artifactPaths(b));
        int reads = fake.reads.get();
        assertSameContents(stock, contents(b.getArtifactManager().root()));
        assertEquals(reads, fake.reads.get(), "stage 1 never reads from jr-artifacts");
    }

    @Test
    void persistedFormIsStableAndReloads() throws Exception {
        enable(Mode.SHADOW);
        FreeStyleBuild b = buildAndSettle(job());
        assertTrue(buildXml(b).contains("<artifactManager class=\"io.github.jenkinsrust.artifacts.JrArtifactManager\"/>"), buildXml(b));
        String amc = Files.readString(new File(j.jenkins.getRootDir(), "jenkins.model.ArtifactManagerConfiguration.xml").toPath(),
                StandardCharsets.UTF_8);
        assertTrue(amc.contains("<io.github.jenkinsrust.artifacts.JrArtifactManagerFactory/>"), amc);
        assertTrue(new File(j.jenkins.getRootDir(), "io.github.jenkinsrust.artifacts.JrArtifactsConfiguration.xml").isFile());

        j.jenkins.reload();
        FreeStyleProject p = j.jenkins.getItemByFullName("p", FreeStyleProject.class);
        FreeStyleBuild reloaded = p.getBuildByNumber(b.getNumber());
        assertInstanceOf(JrArtifactManager.class, reloaded.getArtifactManager());
        assertSame(reloaded, ((JrArtifactManager) reloaded.getArtifactManager()).build(), "onLoad bound the build");
        assertEquals(PATHS.size(), reloaded.getArtifacts().size());
        assertTrue(JrArtifactsConfiguration.get().isFactoryListed());
    }

    @Test
    void copyFailureNeverFailsTheBuildAndRollsBack() throws Exception {
        enable(Mode.PRIMARY);
        JrArtifactsConfiguration.get().setMinBuildsForRates(1);
        fake.failUploads = true;
        long incomplete = ArtifactsStats.get().getIncomplete();
        FreeStyleBuild b = buildAndSettle(job());
        assertEquals(PATHS.size(), b.getArtifacts().size(), "the stock archive is complete");
        assertEquals(CopyState.State.INCOMPLETE, state(b));
        assertEquals(incomplete + 1, ArtifactsStats.get().getIncomplete());
        assertEquals(Mode.VERIFY, JrArtifactsConfiguration.get().getEffectiveMode());
        assertNotNull(JrArtifactsConfiguration.get().getRollbackReason());
        assertTrue(ExtensionList.lookupSingleton(ArtifactsMigrationMonitor.class).isActivated());
        // Never served from an unverified copy.
        JrArtifactsConfiguration.get().clearRollback();
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);
    }

    @Test
    void mismatchedCopyRollsBackAndIsNotServed() throws Exception {
        enable(Mode.PRIMARY);
        fake.corruptCommits = true;
        FreeStyleBuild b = buildAndSettle(job());
        assertEquals(CopyState.State.MISMATCH, state(b));
        assertEquals(Mode.VERIFY, JrArtifactsConfiguration.get().getEffectiveMode());
        assertTrue(ArtifactsMigrationGuard.get().getLastProblem().contains("differs from the stock archive"));
        ArtifactsMigrationMonitor monitor = ExtensionList.lookupSingleton(ArtifactsMigrationMonitor.class);
        assertTrue(monitor.isActivated());
        monitor.reset();
        assertFalse(monitor.isActivated());
        assertEquals(Mode.PRIMARY, JrArtifactsConfiguration.get().getEffectiveMode());
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile, "a mismatched copy is never served");
    }

    // ------------------------------------------------------------------ stage 2

    @Test
    void verifyReadsBackAndComparesThenRollsBackOnDifference() throws Exception {
        enable(Mode.VERIFY);
        FreeStyleProject p = job();
        FreeStyleBuild b = buildAndSettle(p);
        assertEquals(CopyState.State.VERIFIED, state(b));
        long compared = ArtifactsStats.get().getComparedReads();
        long mismatches = ArtifactsStats.get().getReadMismatches();
        VirtualFile root = b.getArtifactManager().root();
        assertSame(new StandardArtifactManager(b).root().getClass(), root.getClass(), "stage 2 serves the stock archive");
        await("compared reads", () -> ArtifactsStats.get().getComparedReads() >= compared + PATHS.size()
                && ShadowCopier.get().isIdle());
        assertEquals(mismatches, ArtifactsStats.get().getReadMismatches());
        assertTrue(fake.reads.get() > 0);
        // Once per build.
        int reads = fake.reads.get();
        b.getArtifactManager().root();
        await("idle", () -> ShadowCopier.get().isIdle());
        assertEquals(reads, fake.reads.get());

        fake.corruptReads = true;
        FreeStyleBuild b2 = buildAndSettle(p);
        assertEquals(CopyState.State.VERIFIED, state(b2), "the listing (sizes and SHA-256) still matches");
        b2.getArtifactManager().root();
        await("read mismatch", () -> ArtifactsStats.get().getReadMismatches() > mismatches);
        await("rollback", () -> JrArtifactsConfiguration.get().getEffectiveMode() == Mode.SHADOW);
        assertTrue(JrArtifactsConfiguration.get().getRollbackReason().contains("from VERIFY to SHADOW"));
    }

    // ------------------------------------------------------------------ stage 3

    @Test
    void primaryServesVerifiedBuildsFromJrArtifacts() throws Exception {
        FreeStyleProject p = job();
        FreeStyleBuild stockBuild = j.buildAndAssertSuccess(p);
        enable(Mode.PRIMARY);
        FreeStyleBuild b = buildAndSettle(p);
        assertEquals(CopyState.State.VERIFIED, state(b));

        VirtualFile root = b.getArtifactManager().root();
        assertInstanceOf(RustVirtualFile.class, root);
        VirtualFile stockRoot = new StandardArtifactManager(b).root();
        assertEquals(stockRoot, root, "same identity (URI) as the stock archive");
        assertEquals(stockRoot.getName(), root.getName());

        int reads = fake.reads.get();
        assertSameContents(contents(stockRoot), contents(root));
        assertTrue(fake.reads.get() > reads, "bytes came from jr-artifacts");
        assertEquals(artifactPaths(stockBuild), artifactPaths(b));
        assertTrue(root.child("dir").isDirectory());
        assertFalse(root.child("dir").isFile());
        assertTrue(root.child("dir/sub/c.txt").isFile());
        assertFalse(root.child("missing.txt").exists());
        assertEquals(stockRoot.child("a.txt").lastModified(), root.child("a.txt").lastModified());

        // Skip serves ranged downloads without reading the skipped bytes.
        fake.readRanges.clear();
        try (InputStream in = root.child("dir/b.bin").open()) {
            assertEquals(2_500_000, in.skip(2_500_000));
            byte[] rest = in.readAllBytes();
            assertEquals(BIG.length - 2_500_000, rest.length);
            assertEquals(BIG[2_500_000], rest[0]);
        }
        // After the skip, each Read ends on a window (chunk) boundary, so the service fetches and
        // verifies each stored chunk once: [2500000, 4 MiB), [4 MiB, 8 MiB), [8 MiB, end).
        long w = RangedReadInputStream.WINDOW;
        assertEquals(List.of(List.of(2_500_000L, w - 2_500_000L), List.of(w, w), List.of(2 * w, BIG.length - 2 * w)),
                List.copyOf(fake.readRanges));

        // Over HTTP: a file, a directory page and the *zip* download equal the stock build's.
        assertArrayEquals(BIG, download(b, "dir/b.bin", null));
        try (JenkinsRule.WebClient wc = j.createWebClient()) {
            assertTrue(wc.goTo(b.getUrl() + "artifact/dir/").getWebResponse().getContentAsString().contains("b.bin"));
        }
        assertSameContents(unzip(download(stockBuild, "*zip*/archive.zip", null)),
                unzip(download(b, "*zip*/archive.zip", null)));
    }

    private static byte[] zip(VirtualFile dir, String includes, String prefix) throws IOException {
        java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream();
        dir.zip(out, includes, null, true, prefix);
        return out.toByteArray();
    }

    /** The equivalence run found entry order, Unix modes and the directory bit differing. */
    @Test
    void primaryZipIsByteForByteTheStockZip() throws Exception {
        enable(Mode.PRIMARY);
        FreeStyleBuild b = buildAndSettle(job());
        VirtualFile root = b.getArtifactManager().root();
        assertInstanceOf(RustVirtualFile.class, root);
        VirtualFile stockRoot = new StandardArtifactManager(b).root();

        int reads = fake.reads.get();
        // As DirectoryBrowserSupport asks: the whole archive with its name as prefix, a glob
        // without prefix, and a subdirectory. "" scans everything, directories included.
        assertArrayEquals(zip(stockRoot, "**", "archive"), zip(root, "**", "archive"));
        assertArrayEquals(zip(stockRoot, "dir/**,*.txt", ""), zip(root, "dir/**,*.txt", ""));
        assertArrayEquals(zip(stockRoot.child("dir"), "**", "dir"), zip(root.child("dir"), "**", "dir"));
        assertArrayEquals(zip(stockRoot, "", null), zip(root, "", null));
        assertTrue(fake.reads.get() > reads, "bytes came from jr-artifacts");

        // Over HTTP, the same build with the adapter on and off.
        byte[] served = download(b, "*zip*/archive.zip", null);
        byte[] servedDir = download(b, "dir/*zip*/dir.zip", null);
        JrArtifactsConfiguration.get().setEnabled(false);
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);
        assertArrayEquals(download(b, "*zip*/archive.zip", null), served);
        assertArrayEquals(download(b, "dir/*zip*/dir.zip", null), servedDir);
    }

    /** A job that archives symbolic links, as golden case artifact-symlinks does. */
    private FreeStyleProject symlinkJob() throws Exception {
        FreeStyleProject p = j.createFreeStyleProject("links");
        p.setAssignedLabel(Label.get("remote"));
        p.getBuildersList().add(new TestBuilder() {
            @Override
            public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                    throws InterruptedException, IOException {
                FilePath d = build.getWorkspace().child("follow");
                d.child("real/target.txt").write("target\n", "UTF-8");
                d.child("link-inside.txt").symlinkTo("real/target.txt", listener);
                d.child("link-dir").symlinkTo("real", listener);
                d.child("link-outside-relative").symlinkTo("../../../../../../../../../../../../etc/hosts", listener);
                d.child("link-dangling").symlinkTo("missing.txt", listener);
                return true;
            }
        });
        p.getPublishersList().add(new ArtifactArchiver("follow/**"));
        return p;
    }

    private int status(Run<?, ?> b, String rel) throws Exception {
        try (JenkinsRule.WebClient wc = j.createWebClient()) {
            wc.setThrowExceptionOnFailingStatusCode(false);
            return wc.goTo(b.getUrl() + "artifact/" + rel, null).getWebResponse().getStatusCode();
        }
    }

    /**
     * The equivalence run found links missing from the artifact list and a link inside the
     * archive served where stock answers 404. Core's link handling is in restricted VirtualFile
     * methods, so such an archive is served from the stock archive.
     */
    @Test
    void primaryArchiveWithSymlinksBehavesLikeStock() throws Exception {
        enable(Mode.PRIMARY);
        FreeStyleBuild b = buildAndSettle(symlinkJob());
        assertEquals(CopyState.State.VERIFIED, state(b));

        List<String> listed = artifactPaths(b);
        int inside = status(b, "follow/link-inside.txt");
        int target = status(b, "follow/real/target.txt");
        byte[] zipped = download(b, "*zip*/archive.zip", null);
        JrArtifactsConfiguration.get().setEnabled(false);
        assertEquals(artifactPaths(b), listed);
        assertEquals(status(b, "follow/link-inside.txt"), inside);
        assertEquals(status(b, "follow/real/target.txt"), target);
        assertArrayEquals(download(b, "*zip*/archive.zip", null), zipped);
        JrArtifactsConfiguration.get().setEnabled(true);

        assertTrue(listed.stream().anyMatch(a -> a.startsWith("follow/link-dangling ")), listed.toString());
        assertEquals(404, inside);
        assertEquals(200, target);
        assertEquals(Boolean.TRUE, CopyState.read(b.getRootDir()).stockOnly);
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);

        // A state file written before stockOnly was recorded: worked out when first served.
        CopyState s = CopyState.read(b.getRootDir());
        s.with(s.state, s.files, s.bytes).write(b.getRootDir());
        assertNull(CopyState.read(b.getRootDir()).stockOnly);
        b.getArtifactManager().onLoad(b);
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);
    }

    /** A job that archives one file with the given content. */
    private FreeStyleProject oneFileJob(String name, String content) throws Exception {
        FreeStyleProject p = j.createFreeStyleProject(name);
        p.getBuildersList().add(new TestBuilder() {
            @Override
            public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                    throws InterruptedException, IOException {
                build.getWorkspace().child("a.txt").write(content, "UTF-8");
                return true;
            }
        });
        p.getPublishersList().add(new ArtifactArchiver("a.txt"));
        return p;
    }

    /**
     * Copies are stored under the job's name. After a rename, a new job with the old name stores
     * its build #1 under the same reference and replaces the copy. The renamed job's build #1 must
     * then not be served (stage 3) or read back (stage 2) from that copy: it holds another job's
     * bytes, which the renamed job's readers may not be allowed to see.
     */
    @Test
    void renamedJobIsNotServedAnotherJobsCopy() throws Exception {
        enable(Mode.PRIMARY);
        FreeStyleProject old = oneFileJob("reused", "renamed job's artifact");
        FreeStyleBuild renamed = buildAndSettle(old);
        assertEquals(CopyState.State.VERIFIED, state(renamed));
        old.renameTo("moved");
        FreeStyleBuild other = buildAndSettle(oneFileJob("reused", "new job's secret artifact"));
        assertEquals(renamed.getNumber(), other.getNumber());
        assertEquals(CopyState.State.VERIFIED, state(other));

        VirtualFile root = renamed.getArtifactManager().root();
        assertFalse(root instanceof RustVirtualFile, "a renamed build is served from the stock archive");
        try (InputStream in = root.child("a.txt").open()) {
            assertEquals("renamed job's artifact", new String(in.readAllBytes(), StandardCharsets.UTF_8));
        }
        assertInstanceOf(RustVirtualFile.class, other.getArtifactManager().root());

        // Stage 2 compares only the build's own copy: no read mismatch, no rollback.
        JrArtifactsConfiguration.get().setMode(Mode.VERIFY);
        long compared = ArtifactsStats.get().getComparedReads();
        renamed.getArtifactManager().root();
        await("comparisons", () -> ShadowCopier.get().isIdle());
        assertEquals(compared, ArtifactsStats.get().getComparedReads());
        assertEquals(Mode.VERIFY, JrArtifactsConfiguration.get().getEffectiveMode());
    }

    @Test
    void primaryFallsBackToStockOnErrors() throws Exception {
        enable(Mode.PRIMARY);
        FreeStyleBuild b = buildAndSettle(job());
        SortedMap<String, byte[]> stock = contents(new StandardArtifactManager(b).root());

        fake.failReads = true; // Stat, List and Read fail; health still SERVING
        long fallbacks = ArtifactsStats.get().getReadFallbacks();
        VirtualFile root = b.getArtifactManager().root();
        assertInstanceOf(RustVirtualFile.class, root);
        assertSameContents(stock, contents(root));
        assertTrue(ArtifactsStats.get().getReadFallbacks() > fallbacks);
        assertEquals(Mode.PRIMARY, JrArtifactsConfiguration.get().getEffectiveMode(), "unavailable is not a mismatch");

        // DATA_LOSS: the reader still gets the stock bytes, and the adapter rolls back.
        fake.failReads = false;
        fake.dataLossReads = true;
        try (InputStream in = b.getArtifactManager().root().child("dir/b.bin").open()) {
            assertArrayEquals(BIG, in.readAllBytes());
        }
        assertEquals(Mode.VERIFY, JrArtifactsConfiguration.get().getEffectiveMode());
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);
    }

    @Test
    void disablingServesStockForBuildsMadeWithTheAdapter() throws Exception {
        enable(Mode.PRIMARY);
        FreeStyleBuild b = buildAndSettle(job());
        assertInstanceOf(RustVirtualFile.class, b.getArtifactManager().root());
        JrArtifactsConfiguration.get().setEnabled(false);
        VirtualFile root = b.getArtifactManager().root();
        assertSame(new StandardArtifactManager(b).root().getClass(), root.getClass());
        int reads = fake.reads.get();
        assertEquals(PATHS.size(), contents(root).size());
        assertEquals(reads, fake.reads.get());
        // Service down while enabled: stock too, without waiting on the network.
        JrArtifactsConfiguration.get().setEnabled(true);
        fake.down = true;
        ArtifactsConnection.get().probe();
        assertFalse(b.getArtifactManager().root() instanceof RustVirtualFile);
    }

    // ------------------------------------------------------------------ delete

    @Test
    void deleteRemovesTheCopy() throws Exception {
        enable(Mode.SHADOW);
        FreeStyleBuild b = buildAndSettle(job());
        assertFalse(fake.pathsOf("p", b.getNumber()).isEmpty());
        b.deleteArtifacts();
        assertNull(CopyState.read(b.getRootDir()), "state file removed at once");
        await("copy deleted", () -> fake.pathsOf("p", b.getNumber()).isEmpty());
        assertTrue(b.getArtifacts().isEmpty());

        FreeStyleBuild b2 = buildAndSettle(b.getParent());
        assertFalse(fake.pathsOf("p", b2.getNumber()).isEmpty());
        b2.delete();
        await("copy deleted", () -> fake.pathsOf("p", b2.getNumber()).isEmpty());
    }

    /** §10.3 version-mismatch trigger: an older jr-artifacts drops the adapter one stage, once. */
    @Test
    void versionMismatchRollsBackOneStageAndArchivingStaysStock() throws Exception {
        enable(Mode.PRIMARY);
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        ArtifactsHealthProbe probe = ExtensionList.lookupSingleton(ArtifactsHealthProbe.class);
        fake.apiPackages = List.of("grpc.health.v1", "jr.common.v1");
        ArtifactsConnection.get().probe();
        probe.checkRollbackTriggers();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());
        assertEquals(Mode.PRIMARY, cfg.getMode(), "configured mode is kept");
        assertTrue(cfg.getRollbackReason().startsWith("Rolled back from PRIMARY to VERIFY: version mismatch between "
                + "adapter and service: jr-artifacts is not compatible with this adapter"), cfg.getRollbackReason());
        assertTrue(ExtensionList.lookupSingleton(ArtifactsMigrationMonitor.class).isActivated());

        // The next probe 30 s later sees the same service: no second drop within the hold-off.
        ArtifactsConnection.get().probe();
        probe.checkRollbackTriggers();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode());

        // Builds still archive, in the stock archive.
        FreeStyleProject p = j.createFreeStyleProject("incompatible");
        p.getBuildersList().add(new TestBuilder() {
            @Override
            public boolean perform(AbstractBuild<?, ?> build, Launcher launcher, BuildListener listener)
                    throws InterruptedException, IOException {
                build.getWorkspace().child("a.txt").write("kept", "UTF-8");
                return true;
            }
        });
        p.getPublishersList().add(new ArtifactArchiver("a.txt"));
        FreeStyleBuild b = j.buildAndAssertSuccess(p);
        assertTrue(new File(b.getArtifactsDir(), "a.txt").isFile(), "stock archive");

        // Once jr-artifacts is upgraded, an administrator steps the stage back up.
        fake.apiPackages = List.of("grpc.health.v1", "jr.artifacts.v1", "jr.common.v1");
        ArtifactsConnection.get().probe();
        probe.checkRollbackTriggers();
        assertEquals(Mode.VERIFY, cfg.getEffectiveMode(), "recovery alone does not move the stage up");
        ExtensionList.lookupSingleton(ArtifactsMigrationMonitor.class).reset();
        assertEquals(Mode.PRIMARY, cfg.getEffectiveMode());
    }
}
