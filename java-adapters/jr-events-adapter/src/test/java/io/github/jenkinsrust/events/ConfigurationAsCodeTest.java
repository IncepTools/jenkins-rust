package io.github.jenkinsrust.events;

import static io.jenkins.plugins.casc.misc.Util.getUnclassifiedRoot;
import static io.jenkins.plugins.casc.misc.Util.toStringFromYamlFile;
import static io.jenkins.plugins.casc.misc.Util.toYamlString;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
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
import org.junit.jupiter.api.Test;

@WithJenkinsConfiguredWithCode
class ConfigurationAsCodeTest {

    @Test
    @ConfiguredWithCode("casc.yaml")
    void importsFromYaml(JenkinsConfiguredWithCodeRule r) {
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:1", cfg.getAddress());
        assertEquals(Mode.DELIVER, cfg.getMode());
        assertEquals(9, cfg.getDeadlineSeconds());
        assertEquals(128, cfg.getMaxInFlight());
        assertEquals("http://localhost:8080/", cfg.getForwardBaseUrl());
        assertEquals(12, cfg.getForwardTimeoutSeconds());
        assertEquals(16, cfg.getForwardConcurrency());
        assertEquals("github-webhook/", cfg.getGithubPath());
        assertEquals("gitlab-hook/", cfg.getGitlabPath());
        assertEquals("gitea-hook/", cfg.getGiteaPath());
        assertEquals("bitbucket-hook/", cfg.getBitbucketPath());
        assertEquals("gitlab-token", cfg.getGitlabTokenCredentialsId());
        assertFalse(cfg.isAutoRollback());
        assertEquals(0.5, cfg.getMismatchThresholdPercent());
        assertEquals(2.5, cfg.getIncompleteThresholdPercent());
        assertEquals(40, cfg.getMinEventsForRates());
        assertEquals(0.5, cfg.getErrorRateThresholdPercent());
        assertEquals(10, cfg.getErrorRateWindowMinutes());
        assertEquals(25, cfg.getLatencyBudgetMillis());
        assertEquals(3.0, cfg.getLatencyBudgetMultiplier());
        assertEquals(30, cfg.getLatencyWindowMinutes());
        assertEquals(200, cfg.getMinCallsForServiceRates());
        assertTrue(cfg.isTlsEnabled());
        assertEquals("test-ca-placeholder", cfg.getTlsServerCaCertificate());
        assertEquals("jr-events-client", cfg.getTlsClientCredentialsId());
        assertTrue(cfg.isAllowPlaintext());
        // Rollback state is recorded by the adapter, never set from YAML.
        assertNull(cfg.getRollbackReason());
    }

    @Test
    @ConfiguredWithCode("casc.yaml")
    void exportsToYaml(JenkinsConfiguredWithCodeRule r) throws Exception {
        ConfigurationContext context = new ConfigurationContext(ConfiguratorRegistry.get());
        CNode node = getUnclassifiedRoot(context).get("jrEvents");
        assertEquals(toStringFromYamlFile(this, "casc-expected.yaml"), toYamlString(node));
    }

    /** Saved names never change: file name, root element, element names. */
    @Test
    @ConfiguredWithCode("casc.yaml")
    void savedXmlNamesAreStable(JenkinsConfiguredWithCodeRule r) throws Exception {
        File cfg = new File(r.jenkins.getRootDir(), "io.github.jenkinsrust.events.JrEventsConfiguration.xml");
        String xml = Files.readString(cfg.toPath(), StandardCharsets.UTF_8);
        assertTrue(xml.contains("<io.github.jenkinsrust.events.JrEventsConfiguration"), xml);
        for (String element : new String[] {"enabled", "address", "deadlineSeconds", "tlsEnabled",
                "tlsServerCaCertificate", "tlsClientCredentialsId", "allowPlaintext", "mode", "autoRollback",
                "mismatchThresholdPercent", "incompleteThresholdPercent", "minEventsForRates", "maxInFlight",
                "forwardBaseUrl", "forwardTimeoutSeconds", "forwardConcurrency", "githubPath", "gitlabPath", "giteaPath", "bitbucketPath",
                "gitlabTokenCredentialsId"}) {
            assertTrue(xml.contains("<" + element + ">"), element + " in " + xml);
        }
        assertTrue(xml.contains("<mode>DELIVER</mode>"), xml);
    }
}
