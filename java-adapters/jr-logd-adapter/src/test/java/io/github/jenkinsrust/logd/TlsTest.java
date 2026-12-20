package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.cloudbees.plugins.credentials.CredentialsScope;
import com.cloudbees.plugins.credentials.SystemCredentialsProvider;
import com.cloudbees.plugins.credentials.impl.CertificateCredentialsImpl;
import hudson.util.FormValidation;
import io.github.jenkinsrust.common.ChannelSettings;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.shaded.io.grpc.TlsServerCredentials;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.function.BooleanSupplier;
import java.util.logging.Level;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.jenkinsci.plugins.workflow.log.FileLogStorage;
import org.jenkinsci.plugins.workflow.log.LogStorage;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.LogRecorder;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * TLS and mutual TLS against the fake on a real Netty TLS server, with certificates made at test
 * time in a temporary directory.
 */
@WithJenkins
class TlsTest {

    private static final String PIPELINE = """
            echo 'hello over TLS'
            parallel a: { echo 'branch a' }, b: { echo 'branch b' }
            echo 'bye'
            """;
    private static final String CRED_ID = "jr-logd-client";
    /** Test-only password of the throwaway client key store. */
    private static final String KEYSTORE_PASSWORD = "throwaway-test-only";

    @TempDir
    Path tmp;

    private JenkinsRule j;
    private FakeLogService fake;
    private TestCerts certs;

    @BeforeEach
    void setUp(JenkinsRule rule) throws Exception {
        j = rule;
        certs = new TestCerts(tmp.toFile());
        fake = new FakeLogService();
        TestTuning.fast();
    }

    @AfterEach
    void tearDown() {
        fake.stop();
        LogdConnection.get().close();
        LogdConnection.channelFactory = LogdConnection.DEFAULT_CHANNEL_FACTORY;
        TestTuning.restore();
    }

    private void startServer(boolean requireClientCert) throws Exception {
        TlsServerCredentials.Builder b = TlsServerCredentials.newBuilder().keyManager(certs.serverCert, certs.serverKey);
        if (requireClientCert) {
            b.trustManager(certs.caCert).clientAuth(TlsServerCredentials.ClientAuth.REQUIRE);
        }
        fake.startNetty(b.build());
    }

    private JrLogdConfiguration configure(boolean tls, String caPem, String credId) {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        cfg.setAddress(fake.address);
        cfg.setMode(Mode.SHADOW);
        cfg.setTlsEnabled(tls);
        cfg.setTlsServerCaCertificate(caPem);
        cfg.setTlsClientCredentialsId(credId);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
        return cfg;
    }

    private void addClientCredential() throws Exception {
        SystemCredentialsProvider.getInstance().getCredentials().add(new CertificateCredentialsImpl(
                CredentialsScope.GLOBAL, CRED_ID, "test client", KEYSTORE_PASSWORD,
                new CertificateCredentialsImpl.PEMEntryKeyStoreSource(certs.clientCertPem, certs.clientKeyPem)));
        SystemCredentialsProvider.getInstance().save();
    }

    private WorkflowRun buildAndAwaitMatch() throws Exception {
        long matched = ShadowStats.get().getMatched();
        WorkflowJob p = j.createProject(WorkflowJob.class);
        p.setDefinition(new CpsFlowDefinition(PIPELINE, true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        await("shadow copy verified", () -> ShadowStats.get().getMatched() > matched);
        byte[] stock = Files.readAllBytes(new File(b.getRootDir(), "log").toPath());
        assertArrayEquals(stock, fake.bytesOf(p.getFullName(), b.getNumber()));
        return b;
    }

    @Test
    void serverTlsWorks() throws Exception {
        startServer(false);
        JrLogdConfiguration cfg = configure(true, certs.caPem, "");
        assertTrue(LogdConnection.get().isUp(), LogdConnection.get().describeHealth());
        assertTrue(LogdConnection.get().describeHealth().contains("TLS"), LogdConnection.get().describeHealth());
        buildAndAwaitMatch();
        FormValidation v = cfg.doTestConnection(fake.address, 5, true, certs.caPem, "", false);
        assertEquals(FormValidation.Kind.OK, v.kind, v.getMessage());
    }

    @Test
    void mutualTlsWithClientCertificateWorks() throws Exception {
        LogRecorder logs = new LogRecorder().record("io.github.jenkinsrust.logd", Level.ALL).capture(1000);
        startServer(true);
        addClientCredential();
        JrLogdConfiguration cfg = configure(true, certs.caPem, CRED_ID);
        assertTrue(LogdConnection.get().isUp(), LogdConnection.get().describeHealth());
        buildAndAwaitMatch();
        FormValidation v = cfg.doTestConnection(fake.address, 5, true, certs.caPem, CRED_ID, false);
        assertEquals(FormValidation.Kind.OK, v.kind, v.getMessage());
        // Key material never reaches the log.
        String keyBody = certs.clientKeyPem.lines().filter(l -> !l.startsWith("-----")).findFirst().orElseThrow();
        for (String m : logs.getMessages()) {
            assertFalse(m.contains(keyBody) || m.contains(KEYSTORE_PASSWORD), m);
        }
    }

    @Test
    void mutualTlsWithoutClientCertificateIsRejectedAndBuildsUseStockLogs() throws Exception {
        startServer(true);
        JrLogdConfiguration cfg = configure(true, certs.caPem, "");
        assertFalse(LogdConnection.get().isUp());
        String health = LogdConnection.get().describeHealth();
        assertTrue(health.startsWith("DOWN"), health);
        FormValidation v = cfg.doTestConnection(fake.address, 5, true, certs.caPem, "", false);
        assertEquals(FormValidation.Kind.ERROR, v.kind);
        assertTrue(v.getMessage().contains("client certificate"), v.getMessage());

        long fallbacks = ShadowStats.get().getStockFallbacks();
        WorkflowJob p = j.createProject(WorkflowJob.class);
        p.setDefinition(new CpsFlowDefinition(PIPELINE, true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        j.assertLogContains("hello over TLS", b);
        assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
        assertTrue(ShadowStats.get().getStockFallbacks() > fallbacks, ShadowStats.get().toString());
        assertTrue(fake.logs.isEmpty(), "nothing reached the service");
    }

    @Test
    void plaintextAgainstTlsServerFailsCleanly() throws Exception {
        startServer(false);
        JrLogdConfiguration cfg = configure(false, "", "");
        assertFalse(LogdConnection.get().isUp());
        FormValidation v = cfg.doTestConnection(fake.address, 5, false, "", "", false);
        assertEquals(FormValidation.Kind.ERROR, v.kind);
        assertTrue(v.getMessage().contains("turn TLS on"), v.getMessage());

        WorkflowJob p = j.createProject(WorkflowJob.class);
        p.setDefinition(new CpsFlowDefinition(PIPELINE, true));
        WorkflowRun b = j.buildAndAssertSuccess(p);
        assertInstanceOf(FileLogStorage.class, LogStorage.of(b.asFlowExecutionOwner()));
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        b.getLogText().writeRawLogTo(0, out);
        assertArrayEquals(Files.readAllBytes(new File(b.getRootDir(), "log").toPath()), out.toByteArray());
    }

    @Test
    void wrongServerCaIsReportedAsTlsProblem() throws Exception {
        startServer(false);
        JrLogdConfiguration cfg = configure(true, certs.otherCaPem, "");
        assertFalse(LogdConnection.get().isUp());
        FormValidation v = cfg.doTestConnection(fake.address, 5, true, certs.otherCaPem, "", false);
        assertEquals(FormValidation.Kind.ERROR, v.kind);
        assertTrue(v.getMessage().contains("TLS handshake"), v.getMessage());
        assertTrue(v.getMessage().contains("not signed by the configured server CA"), v.getMessage());
    }

    @Test
    void plaintextOnlyToLoopbackUnlessAllowed() throws Exception {
        assertTrue(GrpcChannels.isLoopback("localhost:7411"));
        assertTrue(GrpcChannels.isLoopback("127.0.0.1:7411"));
        assertTrue(GrpcChannels.isLoopback("[::1]:7411"));
        assertTrue(GrpcChannels.isLoopback("dns:///localhost:7411"));
        assertFalse(GrpcChannels.isLoopback("logd.example.internal:7411"));
        assertFalse(GrpcChannels.isLoopback("10.0.0.5:7411"));
        assertFalse(GrpcChannels.isLoopback("localhost.example.internal:7411"));
        assertFalse(GrpcChannels.isLoopback("127.0.0.1.example.internal:7411"));

        ChannelSettings refused = new ChannelSettings("logd.example.internal:7411", false, "", "", false);
        StatusRuntimeException e = assertThrows(StatusRuntimeException.class, () -> GrpcChannels.resolve(refused));
        assertTrue(GrpcChannels.describe(e, false, LogdConnection.SERVICE).contains("loopback"), GrpcChannels.describe(e, false, LogdConnection.SERVICE));
        GrpcChannels.resolve(new ChannelSettings("logd.example.internal:7411", false, "", "", true));

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        assertEquals(FormValidation.Kind.ERROR, cfg.doCheckAddress("logd.example.internal:7411", false, false).kind);
        assertEquals(FormValidation.Kind.WARNING, cfg.doCheckAddress("logd.example.internal:7411", false, true).kind);
        assertEquals(FormValidation.Kind.OK, cfg.doCheckAddress("logd.example.internal:7411", true, false).kind);
        assertEquals(FormValidation.Kind.WARNING, cfg.doCheckAllowPlaintext(true).kind);
        assertEquals(FormValidation.Kind.ERROR, cfg.doCheckTlsServerCaCertificate("not a certificate").kind);
        assertEquals(FormValidation.Kind.OK, cfg.doCheckTlsServerCaCertificate(certs.caPem).kind);

        // A refused configuration is reported by the probe; no channel is opened.
        cfg.setAddress("logd.example.internal:7411");
        cfg.setTlsEnabled(false);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
        assertFalse(LogdConnection.get().isUp());
        assertTrue(LogdConnection.get().describeHealth().contains("loopback"), LogdConnection.get().describeHealth());
    }

    @Test
    void missingCredentialIsAConfigurationProblem() throws Exception {
        ChannelSettings s = new ChannelSettings("localhost:7411", true, certs.caPem, "no-such-id", false);
        StatusRuntimeException e = assertThrows(StatusRuntimeException.class, () -> GrpcChannels.resolve(s));
        assertTrue(GrpcChannels.describe(e, true, LogdConnection.SERVICE).contains("not found"), GrpcChannels.describe(e, true, LogdConnection.SERVICE));
    }

    private static void await(String what, BooleanSupplier cond) throws InterruptedException {
        long end = System.currentTimeMillis() + 60_000;
        while (!cond.getAsBoolean()) {
            if (System.currentTimeMillis() > end) {
                throw new AssertionError("timed out waiting for " + what + "; stats: " + ShadowStats.get()
                        + "; health: " + LogdConnection.get().describeHealth());
            }
            Thread.sleep(50);
        }
    }
}
