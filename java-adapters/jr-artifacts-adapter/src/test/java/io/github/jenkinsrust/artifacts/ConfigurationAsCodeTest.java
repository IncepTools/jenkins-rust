package io.github.jenkinsrust.artifacts;

import static io.jenkins.plugins.casc.misc.Util.getUnclassifiedRoot;
import static io.jenkins.plugins.casc.misc.Util.toStringFromYamlFile;
import static io.jenkins.plugins.casc.misc.Util.toYamlString;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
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
import jenkins.model.ArtifactManagerConfiguration;
import org.junit.jupiter.api.Test;

@WithJenkinsConfiguredWithCode
class ConfigurationAsCodeTest {

    @Test
    @ConfiguredWithCode("casc.yaml")
    void importsFromYaml(JenkinsConfiguredWithCodeRule r) throws Exception {
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:7421", cfg.getAddress());
        assertEquals(Mode.PRIMARY, cfg.getMode());
        assertEquals(7, cfg.getDeadlineSeconds());
        assertEquals(900, cfg.getTransferDeadlineSeconds());
        assertFalse(cfg.isAutoRollback());
        assertEquals(0.5, cfg.getMismatchThresholdPercent());
        assertEquals(2.5, cfg.getIncompleteThresholdPercent());
        assertEquals(50, cfg.getMinBuildsForRates());
        assertEquals(0.5, cfg.getErrorRateThresholdPercent());
        assertEquals(10, cfg.getErrorRateWindowMinutes());
        assertEquals(25, cfg.getLatencyBudgetMillis());
        assertEquals(3.0, cfg.getLatencyBudgetMultiplier());
        assertEquals(30, cfg.getLatencyWindowMinutes());
        assertEquals(200, cfg.getMinCallsForServiceRates());
        assertTrue(cfg.isTlsEnabled());
        assertEquals("test-ca-placeholder", cfg.getTlsServerCaCertificate());
        assertEquals("jr-artifacts-client", cfg.getTlsClientCredentialsId());
        assertTrue(cfg.isAllowPlaintext());
        // Rollback state is recorded by the adapter, never set from YAML.
        assertNull(cfg.getRollbackReason());

        // The factory is listed in core's artifact manager configuration, under its symbol.
        assertEquals(1, ArtifactManagerConfiguration.get().getArtifactManagerFactories().size());
        assertInstanceOf(JrArtifactManagerFactory.class, ArtifactManagerConfiguration.get().getArtifactManagerFactories().get(0));
        assertTrue(cfg.isFactoryListed());

        // Stable saved names: the global configuration file and the factory element.
        assertTrue(new File(r.jenkins.getRootDir(), "io.github.jenkinsrust.artifacts.JrArtifactsConfiguration.xml").isFile());
        String amc = Files.readString(new File(r.jenkins.getRootDir(), "jenkins.model.ArtifactManagerConfiguration.xml").toPath(),
                StandardCharsets.UTF_8);
        assertTrue(amc.contains("<io.github.jenkinsrust.artifacts.JrArtifactManagerFactory/>"), amc);

        // The saved file loads to the same settings.
        JrArtifactsConfiguration reloaded = new JrArtifactsConfiguration();
        assertEquals(Mode.PRIMARY, reloaded.getMode());
        assertEquals(900, reloaded.getTransferDeadlineSeconds());
        assertEquals("localhost:7421", reloaded.getAddress());
    }

    @Test
    @ConfiguredWithCode("casc.yaml")
    void exportsToYaml(JenkinsConfiguredWithCodeRule r) throws Exception {
        ConfigurationContext context = new ConfigurationContext(ConfiguratorRegistry.get());
        CNode node = getUnclassifiedRoot(context).get("jrArtifacts");
        assertEquals(toStringFromYamlFile(this, "casc-expected.yaml"), toYamlString(node));
        String factories = toYamlString(getUnclassifiedRoot(context).get("artifactManager"));
        assertTrue(factories.contains("jrArtifacts"), factories);
    }
}
