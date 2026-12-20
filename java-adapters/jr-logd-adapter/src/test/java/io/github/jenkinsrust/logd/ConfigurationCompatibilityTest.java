package io.github.jenkinsrust.logd;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.jenkins.plugins.casc.misc.ConfiguredWithCode;
import io.jenkins.plugins.casc.misc.JenkinsConfiguredWithCodeRule;
import io.jenkins.plugins.casc.misc.junit.jupiter.WithJenkinsConfiguredWithCode;
import java.io.File;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.junit.jupiter.api.Test;

/**
 * The connection settings moved to {@code AbstractServiceConfiguration} in jr-common-adapter.
 * Configuration written before that move must load unchanged: the JCasC file used since the first
 * release ({@code casc.yaml}) and a saved global-configuration XML file written by the adapter
 * before the move ({@code saved-config-v0.0.0.xml}, made by version 0.0.0 with the same values plus
 * a recorded rollback). Both must give the same settings.
 */
@WithJenkinsConfiguredWithCode
class ConfigurationCompatibilityTest {

    /** The global-configuration file name and root element: the class name, never changed. */
    private static final String PERSISTED_NAME = "io.github.jenkinsrust.logd.JrLogdConfiguration";

    /** Settings added after 0.0.0, with their defaults (docs/10-migration-plan.md §10.3). */
    private static final Set<String> SERVICE_TRIGGER_ELEMENTS = Set.of("errorRateThresholdPercent",
            "errorRateWindowMinutes", "latencyBudgetMillis", "latencyBudgetMultiplier", "latencyWindowMinutes",
            "minCallsForServiceRates");

    private static final Pattern ELEMENT = Pattern.compile("^\\s*<([A-Za-z][A-Za-z0-9.]*)>", Pattern.MULTILINE);

    @Test
    @ConfiguredWithCode("casc.yaml")
    void oldJcascAndOldSavedXmlLoadIdentically(JenkinsConfiguredWithCodeRule r) throws Exception {
        Map<String, Object> fromCasc = settings(JrLogdConfiguration.get());

        // JCasC saved the settings under the same file name as before the move.
        File file = new File(r.jenkins.getRootDir(), PERSISTED_NAME + ".xml");
        assertTrue(file.isFile(), "saved as " + file.getName());

        // Replace it with the file written by the version before the move, and load it.
        String fixture;
        try (InputStream in = getClass().getResourceAsStream("saved-config-v0.0.0.xml")) {
            fixture = new String(in.readAllBytes(), StandardCharsets.UTF_8);
        }
        Files.writeString(file.toPath(), fixture, StandardCharsets.UTF_8);
        JrLogdConfiguration fromXml = new JrLogdConfiguration(); // the constructor loads the file
        assertEquals(fromCasc, settings(fromXml));

        // The rollback state (no JCasC key) loads too.
        assertEquals(Mode.VERIFY, fromXml.getRolledBackTo());
        assertEquals(Mode.VERIFY, fromXml.getEffectiveMode());
        assertEquals("Rolled back from PRIMARY to VERIFY: fixture reason", fromXml.getRollbackReason());
        assertEquals(1797472982540L, fromXml.getRollbackTime());

        // The registered singleton reloads it the same way.
        JrLogdConfiguration.get().load();
        assertEquals(fromCasc, settings(JrLogdConfiguration.get()));

        // Saving again keeps the root element and every element name, so an older adapter can still
        // read what this one writes. (Field order may differ; XStream reads by name.)
        fromXml.save();
        String resaved = Files.readString(file.toPath(), StandardCharsets.UTF_8);
        // The service rollback trigger settings were added after 0.0.0: an old file loads their
        // defaults (in settings() above), and saving adds exactly their elements.
        Set<String> expected = elements(fixture);
        expected.addAll(SERVICE_TRIGGER_ELEMENTS);
        assertEquals(expected, elements(resaved));
        assertTrue(resaved.contains("<" + PERSISTED_NAME + ">"), resaved);
    }

    private static Map<String, Object> settings(JrLogdConfiguration c) {
        Map<String, Object> m = new LinkedHashMap<>();
        m.put("enabled", c.isEnabled());
        m.put("address", c.getAddress());
        m.put("mode", c.getMode());
        m.put("deadlineSeconds", c.getDeadlineSeconds());
        m.put("autoRollback", c.isAutoRollback());
        m.put("mismatchThresholdPercent", c.getMismatchThresholdPercent());
        m.put("incompleteThresholdPercent", c.getIncompleteThresholdPercent());
        m.put("minBuildsForRates", c.getMinBuildsForRates());
        m.put("tlsEnabled", c.isTlsEnabled());
        m.put("tlsServerCaCertificate", c.getTlsServerCaCertificate());
        m.put("tlsClientCredentialsId", c.getTlsClientCredentialsId());
        m.put("allowPlaintext", c.isAllowPlaintext());
        m.put("errorRateThresholdPercent", c.getErrorRateThresholdPercent());
        m.put("errorRateWindowMinutes", c.getErrorRateWindowMinutes());
        m.put("latencyBudgetMillis", c.getLatencyBudgetMillis());
        m.put("latencyBudgetMultiplier", c.getLatencyBudgetMultiplier());
        m.put("latencyWindowMinutes", c.getLatencyWindowMinutes());
        m.put("minCallsForServiceRates", c.getMinCallsForServiceRates());
        return m;
    }

    private static Set<String> elements(String xml) {
        Set<String> names = new TreeSet<>();
        Matcher m = ELEMENT.matcher(xml);
        while (m.find()) {
            names.add(m.group(1));
        }
        return names;
    }
}
