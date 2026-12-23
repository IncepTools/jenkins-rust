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
        // Not in this YAML: the service rollback triggers keep their §10.3 defaults
        // (the latency budgets as measured: 10 ms per control call, 25 ms per bulk read).
        assertEquals(1.0, cfg.getErrorRateThresholdPercent());
        assertEquals(5, cfg.getErrorRateWindowMinutes());
        assertEquals(10, cfg.getLatencyBudgetMillis());
        assertEquals(25, cfg.getBulkLatencyBudgetMillis());
        assertEquals(2.0, cfg.getLatencyBudgetMultiplier());
        assertEquals(15, cfg.getLatencyWindowMinutes());
        assertEquals(100, cfg.getMinCallsForServiceRates());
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
