package io.github.jenkinsrust.events;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.jenkins.plugins.casc.ConfigurationAsCode;
import io.jenkins.plugins.casc.misc.JenkinsConfiguredWithCodeRule;
import io.jenkins.plugins.casc.misc.junit.jupiter.WithJenkinsConfiguredWithCode;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.Test;

/**
 * Loads the JCasC examples of the operator guide (docs/user-guide/events.md) as written, so the
 * keys and values it shows are ones this plugin accepts. An example is the {@code yaml} block
 * right after a {@code <!-- jcasc-example -->} line.
 */
@WithJenkinsConfiguredWithCode
class UserGuideJcascTest {

    static final String GUIDE = "docs/user-guide/events.md";

    @Test
    void guideHasTwoExamples() throws IOException {
        assertEquals(2, examples(GUIDE).size());
    }

    @Test
    void firstStageExample(JenkinsConfiguredWithCodeRule r) throws Exception {
        apply(examples(GUIDE).get(0));
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("localhost:7441", cfg.getAddress());
        assertEquals(Mode.OBSERVE, cfg.getMode());
        assertEquals("github-webhook/", cfg.getGithubPath());
        assertEquals("", cfg.getGitlabPath());
        assertEquals("", cfg.getForwardBaseUrl());
        assertFalse(cfg.isTlsEnabled());
    }

    @Test
    void productionExample(JenkinsConfiguredWithCodeRule r) throws Exception {
        apply(examples(GUIDE).get(1));
        JrEventsConfiguration cfg = JrEventsConfiguration.get();
        assertTrue(cfg.isEnabled());
        assertEquals("jr-events.example.internal:7441", cfg.getAddress());
        assertEquals(Mode.DELIVER, cfg.getMode());
        assertEquals("http://localhost:8080/", cfg.getForwardBaseUrl());
        assertEquals("github-webhook/", cfg.getGithubPath());
        assertEquals("gitlab-webhook/post", cfg.getGitlabPath());
        assertEquals("gitlab-webhook-token", cfg.getGitlabTokenCredentialsId());
        assertTrue(cfg.isTlsEnabled());
        assertTrue(cfg.getTlsServerCaCertificate().startsWith("-----BEGIN CERTIFICATE-----"),
                cfg.getTlsServerCaCertificate());
        assertTrue(cfg.getTlsServerCaCertificate().endsWith("-----END CERTIFICATE-----"),
                cfg.getTlsServerCaCertificate());
        assertEquals("jr-events-client", cfg.getTlsClientCredentialsId());
        assertEquals(20, cfg.getLatencyBudgetMillis());
        assertFalse(cfg.isAllowPlaintext());
        assertNull(cfg.getRollbackReason());
    }

    /** Applies one YAML document through JCasC, as an administrator's file would be. */
    static void apply(String yaml) throws Exception {
        Path file = Files.createTempFile("user-guide-", ".yaml");
        try {
            Files.writeString(file, yaml, StandardCharsets.UTF_8);
            ConfigurationAsCode.get().configure(file.toString());
        } finally {
            Files.deleteIfExists(file);
        }
    }

    /**
     * @param guide path of the guide below the repository root
     * @return the marked {@code yaml} blocks of the guide, in order
     */
    static List<String> examples(String guide) throws IOException {
        List<String> lines = Files.readAllLines(repositoryRoot().resolve(guide), StandardCharsets.UTF_8);
        List<String> blocks = new ArrayList<>();
        for (int i = 0; i < lines.size(); i++) {
            if (!lines.get(i).trim().equals("<!-- jcasc-example -->")) {
                continue;
            }
            assertTrue(i + 1 < lines.size() && lines.get(i + 1).equals("```yaml"),
                    guide + ": a yaml block must follow the marker on line " + (i + 1));
            StringBuilder block = new StringBuilder();
            int j = i + 2;
            for (; j < lines.size() && !lines.get(j).equals("```"); j++) {
                block.append(lines.get(j)).append('\n');
            }
            assertTrue(j < lines.size(), guide + ": unterminated yaml block after line " + (i + 1));
            blocks.add(block.toString());
            i = j;
        }
        return blocks;
    }

    /** The module directory is {@code java-adapters/<module>}; the guide is two levels up. */
    static Path repositoryRoot() {
        Path module = Path.of(System.getProperty("basedir", System.getProperty("user.dir")));
        return module.toAbsolutePath().getParent().getParent();
    }
}
