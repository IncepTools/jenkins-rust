package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.jenkins.plugins.casc.ConfigurationContext;
import io.jenkins.plugins.casc.ConfiguratorRegistry;
import io.jenkins.plugins.casc.misc.ConfiguredWithCode;
import io.jenkins.plugins.casc.misc.JenkinsConfiguredWithCodeRule;
import io.jenkins.plugins.casc.misc.junit.jupiter.WithJenkinsConfiguredWithCode;
import io.jenkins.plugins.casc.model.CNode;
import static io.jenkins.plugins.casc.misc.Util.getUnclassifiedRoot;
import static io.jenkins.plugins.casc.misc.Util.toStringFromYamlFile;
import static io.jenkins.plugins.casc.misc.Util.toYamlString;
import org.junit.jupiter.api.Test;

@WithJenkinsConfiguredWithCode
class ConfigurationAsCodeTest {

    @Test
    @ConfiguredWithCode("casc.yaml")
    void importsFromYaml(JenkinsConfiguredWithCodeRule r) {
        JrLogdConfiguration cfg = JrLogdConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:7411", cfg.getAddress());
        assertEquals(Mode.PRIMARY, cfg.getMode());
        assertEquals(7, cfg.getDeadlineSeconds());
        assertEquals(false, cfg.isAutoRollback());
        assertEquals(0.5, cfg.getMismatchThresholdPercent());
        assertEquals(2.5, cfg.getIncompleteThresholdPercent());
        assertEquals(50, cfg.getMinBuildsForRates());
        assertTrue(cfg.isTlsEnabled());
        assertEquals("test-ca-placeholder", cfg.getTlsServerCaCertificate());
        assertEquals("jr-logd-client", cfg.getTlsClientCredentialsId());
        assertTrue(cfg.isAllowPlaintext());
        // Rollback state is recorded by the adapter, never set from YAML.
        assertEquals(null, cfg.getRollbackReason());
    }

    @Test
    @ConfiguredWithCode("casc.yaml")
    void exportsToYaml(JenkinsConfiguredWithCodeRule r) throws Exception {
        ConfigurationContext context = new ConfigurationContext(ConfiguratorRegistry.get());
        CNode node = getUnclassifiedRoot(context).get("jrLogd");
        assertEquals(toStringFromYamlFile(this, "casc-expected.yaml"), toYamlString(node));
    }
}
