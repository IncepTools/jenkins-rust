package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import com.cloudbees.plugins.credentials.CredentialsScope;
import com.cloudbees.plugins.credentials.SystemCredentialsProvider;
import com.cloudbees.plugins.credentials.impl.CertificateCredentialsImpl;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;
import org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition;
import org.jenkinsci.plugins.workflow.job.WorkflowJob;
import org.jenkinsci.plugins.workflow.job.WorkflowRun;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/**
 * Optional: runs against a real jr-logd. Skipped unless {@code -Djr.logd.address=localhost:7411}
 * is given, so the normal build never needs the service:
 * {@code make run-logd} then {@code mvn test -Dtest=RealServiceTest -Djr.logd.address=localhost:7411}.
 *
 * <p>Against a jr-logd with a {@code [tls]} table, also pass {@code -Djr.logd.tls.ca=<server CA file>}
 * and, for mutual TLS, {@code -Djr.logd.tls.clientCert=<file>} and {@code -Djr.logd.tls.clientKey=<file>}
 * (PEM; throwaway test certificates only). The client certificate is stored as a Jenkins
 * certificate credential, as in production.
 */
@WithJenkins
class RealServiceTest {

    @Test
    void shadowAndPrimaryAgainstRealService(JenkinsRule j) throws Exception {
        String address = System.getProperty("jr.logd.address", "");
        assumeTrue(!address.isEmpty(), "set -Djr.logd.address to run against a real jr-logd");

        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        String ca = System.getProperty("jr.logd.tls.ca", "");
        if (!ca.isEmpty()) {
            cfg.setTlsEnabled(true);
            cfg.setTlsServerCaCertificate(Files.readString(Path.of(ca)));
            String cert = System.getProperty("jr.logd.tls.clientCert", "");
            String key = System.getProperty("jr.logd.tls.clientKey", "");
            if (!cert.isEmpty() && !key.isEmpty()) {
                SystemCredentialsProvider.getInstance().getCredentials().add(new CertificateCredentialsImpl(
                        CredentialsScope.GLOBAL, "real-jr-logd-client", "", "throwaway-test-only",
                        new CertificateCredentialsImpl.PEMEntryKeyStoreSource(
                                Files.readString(Path.of(cert)), Files.readString(Path.of(key)))));
                cfg.setTlsClientCredentialsId("real-jr-logd-client");
            }
        }
        cfg.setAddress(address);
        cfg.setMode(Mode.PRIMARY);
        cfg.setEnabled(true);
        LogdConnection.get().probe();
        assertTrue(LogdConnection.get().isUp(), LogdConnection.get().describeHealth());

        // A unique job name, so reruns against the same service never reuse a closed log.
        WorkflowJob p = j.createProject(WorkflowJob.class, "real-" + System.nanoTime());
        p.setDefinition(new CpsFlowDefinition("""
                echo 'hello'
                parallel a: { echo 'branch a' }, b: { echo 'branch b' }
                echo 'é and \\u001B[31mred\\u001B[0m'
                """, true));
        long matched = ShadowStats.get().getMatched();
        WorkflowRun b = j.buildAndAssertSuccess(p);
        long end = System.currentTimeMillis() + 60_000;
        while (ShadowStats.get().getMatched() == matched && System.currentTimeMillis() < end) {
            assertEquals(0, ShadowStats.get().getMismatched(), ShadowStats.get().toString());
            Thread.sleep(50);
        }
        assertTrue(ShadowStats.get().getMatched() > matched, ShadowStats.get().toString());
        while (b.isLogUpdated() && System.currentTimeMillis() < end) {
            Thread.sleep(50);
        }
        byte[] stock = Files.readAllBytes(new File(b.getRootDir(), "log").toPath());
        ByteArrayOutputStream raw = new ByteArrayOutputStream();
        b.getLogText().writeRawLogTo(0, raw);
        assertArrayEquals(stock, raw.toByteArray());
        assertTrue(LogStorageOf.isPrimary(b), "verified build reads through jr-logd");
    }

    /** Small helper so the assertion message stays readable. */
    static final class LogStorageOf {
        static boolean isPrimary(WorkflowRun b) {
            return org.jenkinsci.plugins.workflow.log.LogStorage.of(b.asFlowExecutionOwner()) instanceof PrimaryReadStorage;
        }
    }
}
