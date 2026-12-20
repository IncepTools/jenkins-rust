package io.github.jenkinsrust.fingerprints;

import static io.jenkins.plugins.casc.misc.Util.getUnclassifiedRoot;
import static io.jenkins.plugins.casc.misc.Util.toStringFromYamlFile;
import static io.jenkins.plugins.casc.misc.Util.toYamlString;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.jenkins.plugins.casc.ConfigurationContext;
import io.jenkins.plugins.casc.ConfiguratorRegistry;
import io.jenkins.plugins.casc.misc.ConfiguredWithCode;
import io.jenkins.plugins.casc.misc.JenkinsConfiguredWithCodeRule;
import io.jenkins.plugins.casc.misc.junit.jupiter.WithJenkinsConfiguredWithCode;
import io.jenkins.plugins.casc.model.CNode;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import jenkins.fingerprints.GlobalFingerprintConfiguration;
import org.junit.jupiter.api.Test;

@WithJenkinsConfiguredWithCode
class ConfigurationAsCodeTest {

    @Test
    @ConfiguredWithCode("casc.yaml")
    void importsFromYaml(JenkinsConfiguredWithCodeRule r) {
        JrFingerprintsConfiguration cfg = JrFingerprintsConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:7431", cfg.getAddress());
        assertEquals(Mode.PRIMARY, cfg.getMode());
        assertEquals(9, cfg.getDeadlineSeconds());
        assertEquals(false, cfg.isAutoRollback());
        assertEquals(0.5, cfg.getMismatchThresholdPercent());
        assertEquals(2.5, cfg.getIncompleteThresholdPercent());
        assertEquals(40, cfg.getMinCopiesForRates());
        assertEquals(0.5, cfg.getErrorRateThresholdPercent());
        assertEquals(10, cfg.getErrorRateWindowMinutes());
        assertEquals(25, cfg.getLatencyBudgetMillis());
        assertEquals(3.0, cfg.getLatencyBudgetMultiplier());
        assertEquals(30, cfg.getLatencyWindowMinutes());
        assertEquals(200, cfg.getMinCallsForServiceRates());
        assertTrue(cfg.isTlsEnabled());
        assertEquals("test-ca-placeholder", cfg.getTlsServerCaCertificate());
        assertEquals("jr-fingerprints-client", cfg.getTlsClientCredentialsId());
        assertTrue(cfg.isAllowPlaintext());
        // Rollback state is recorded by the adapter, never set from YAML.
        assertNull(cfg.getRollbackReason());
        // The storage is selected through core's own JCasC section.
        assertTrue(JrFingerprintStorage.isSelected());
    }

    @Test
    @ConfiguredWithCode("casc.yaml")
    void exportsToYaml(JenkinsConfiguredWithCodeRule r) throws Exception {
        ConfigurationContext context = new ConfigurationContext(ConfiguratorRegistry.get());
        CNode node = getUnclassifiedRoot(context).get("jrFingerprints");
        assertEquals(toStringFromYamlFile(this, "casc-expected.yaml"), toYamlString(node));
        CNode storage = getUnclassifiedRoot(context).get("fingerprints");
        assertTrue(toYamlString(storage).contains("jrFingerprintStorage"), toYamlString(storage));
    }

    /** Saved names never change: file name, root element, element names, storage class. */
    @Test
    @ConfiguredWithCode("casc.yaml")
    void savedXmlNamesAreStable(JenkinsConfiguredWithCodeRule r) throws Exception {
        File cfg = new File(r.jenkins.getRootDir(), "io.github.jenkinsrust.fingerprints.JrFingerprintsConfiguration.xml");
        String xml = Files.readString(cfg.toPath(), StandardCharsets.UTF_8);
        assertTrue(xml.contains("<io.github.jenkinsrust.fingerprints.JrFingerprintsConfiguration"), xml);
        for (String element : new String[] {"enabled", "address", "deadlineSeconds", "tlsEnabled",
                "tlsServerCaCertificate", "tlsClientCredentialsId", "allowPlaintext", "mode", "autoRollback",
                "mismatchThresholdPercent", "incompleteThresholdPercent", "minCopiesForRates"}) {
            assertTrue(xml.contains("<" + element + ">"), element + " in " + xml);
        }
        assertTrue(xml.contains("<mode>PRIMARY</mode>"), xml);

        GlobalFingerprintConfiguration.get().save();
        File core = new File(r.jenkins.getRootDir(), "jenkins.fingerprints.GlobalFingerprintConfiguration.xml");
        String coreXml = Files.readString(core.toPath(), StandardCharsets.UTF_8);
        assertTrue(coreXml.contains("class=\"io.github.jenkinsrust.fingerprints.JrFingerprintStorage\""), coreXml);
    }
}
