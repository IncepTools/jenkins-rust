package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import com.cloudbees.plugins.credentials.common.StandardCertificateCredentials;
import com.cloudbees.plugins.credentials.common.StandardListBoxModel;
import hudson.Util;
import hudson.security.ACL;
import hudson.util.FormValidation;
import hudson.util.ListBoxModel;
import jenkins.model.GlobalConfiguration;
import jenkins.model.Jenkins;
import org.jenkinsci.Symbol;
import org.kohsuke.stapler.DataBoundSetter;
import org.kohsuke.stapler.QueryParameter;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.verb.POST;
import net.sf.json.JSONObject;

/**
 * Global settings for the jr-logd adapter, in <b>Manage Jenkins → System</b> and in
 * Configuration as Code under {@code unclassified: jrLogd:}.
 *
 * <p>The adapter is <b>off by default</b>. While it is off, or while jr-logd is unreachable,
 * Pipeline builds use the stock file log storage, unchanged.
 */
@Extension
@Symbol("jrLogd")
public class JrLogdConfiguration extends GlobalConfiguration {

    /** Default deadline for one gRPC call, in seconds (docs/03-architecture.md §3.7). */
    public static final int DEFAULT_DEADLINE_SECONDS = 5;

    static final int MAX_DEADLINE_SECONDS = 300;

    private boolean enabled;
    private String address = "";
    private Mode mode = Mode.SHADOW;
    private int deadlineSeconds = DEFAULT_DEADLINE_SECONDS;
    private boolean autoRollback = true;
    private double mismatchThresholdPercent = 0.0;
    private double incompleteThresholdPercent = 1.0;
    private int minBuildsForRates = 20;
    private boolean tlsEnabled;
    private String tlsServerCaCertificate = "";
    private String tlsClientCredentialsId = "";
    private boolean allowPlaintext;

    // Rollback state: written by MigrationGuard, cleared by an administrator. Not settable from
    // JCasC on purpose (no setters): it records what happened, it is not configuration.
    private Mode rolledBackTo;
    private String rollbackReason;
    private long rollbackTime;

    /** Loads the saved settings. */
    public JrLogdConfiguration() {
        load();
    }

    /** @return the singleton instance */
    public static @NonNull JrLogdConfiguration get() {
        return ExtensionList.lookupSingleton(JrLogdConfiguration.class);
    }

    /** @return whether the adapter is on. Default: off. */
    public boolean isEnabled() {
        return enabled;
    }

    /** @param enabled whether the adapter is on */
    @DataBoundSetter
    public void setEnabled(boolean enabled) {
        this.enabled = enabled;
        save();
    }

    /** @return the gRPC target of jr-logd, for example {@code jr-logd:50051}; empty if unset */
    public @NonNull String getAddress() {
        return address == null ? "" : address;
    }

    /** @param address gRPC target of jr-logd ({@code host:port} or a gRPC target URI) */
    @DataBoundSetter
    public void setAddress(String address) {
        this.address = Util.fixNull(address).trim();
        save();
    }

    /** @return the migration stage the adapter runs in. Default: {@link Mode#SHADOW}. */
    public @NonNull Mode getMode() {
        return mode == null ? Mode.SHADOW : mode;
    }

    /** @param mode migration stage; {@code null} means {@link Mode#SHADOW} */
    @DataBoundSetter
    public void setMode(Mode mode) {
        this.mode = mode == null ? Mode.SHADOW : mode;
        save();
    }

    /** @return the deadline for each gRPC call, in seconds */
    public int getDeadlineSeconds() {
        return deadlineSeconds <= 0 ? DEFAULT_DEADLINE_SECONDS : Math.min(deadlineSeconds, MAX_DEADLINE_SECONDS);
    }

    /** @param deadlineSeconds deadline for each gRPC call, 1 to 300 seconds; other values are clamped */
    @DataBoundSetter
    public void setDeadlineSeconds(int deadlineSeconds) {
        this.deadlineSeconds = deadlineSeconds <= 0 ? DEFAULT_DEADLINE_SECONDS : Math.min(deadlineSeconds, MAX_DEADLINE_SECONDS);
        save();
    }

    /** @return whether thresholds trigger an automatic drop of one stage. Default: on. */
    public boolean isAutoRollback() {
        return autoRollback;
    }

    /** @param autoRollback whether thresholds trigger an automatic drop of one stage */
    @DataBoundSetter
    public void setAutoRollback(boolean autoRollback) {
        this.autoRollback = autoRollback;
        save();
    }

    /** @return mismatch rate (percent) above which the adapter rolls back. Default 0: any mismatch. */
    public double getMismatchThresholdPercent() {
        return mismatchThresholdPercent;
    }

    /** @param value mismatch rate in percent, 0 to 100; other values are clamped */
    @DataBoundSetter
    public void setMismatchThresholdPercent(double value) {
        this.mismatchThresholdPercent = clampPercent(value);
        save();
    }

    /** @return incomplete-copy rate (percent) above which the adapter rolls back. Default 1. */
    public double getIncompleteThresholdPercent() {
        return incompleteThresholdPercent;
    }

    /** @param value incomplete-copy rate in percent, 0 to 100; other values are clamped */
    @DataBoundSetter
    public void setIncompleteThresholdPercent(double value) {
        this.incompleteThresholdPercent = clampPercent(value);
        save();
    }

    /** @return finished copies needed before the incomplete rate is judged. Default 20. */
    public int getMinBuildsForRates() {
        return Math.max(1, minBuildsForRates);
    }

    /** @param value finished copies needed before the incomplete rate is judged (at least 1) */
    @DataBoundSetter
    public void setMinBuildsForRates(int value) {
        this.minBuildsForRates = Math.max(1, value);
        save();
    }

    /** @return whether the gRPC channel uses TLS. Default: off (plaintext, loopback only). */
    public boolean isTlsEnabled() {
        return tlsEnabled;
    }

    /** @param tlsEnabled whether the gRPC channel uses TLS */
    @DataBoundSetter
    public void setTlsEnabled(boolean tlsEnabled) {
        this.tlsEnabled = tlsEnabled;
        save();
    }

    /**
     * @return PEM certificate(s) of the CA that signs jr-logd's server certificate; empty means
     *     the JVM's default trust store. A CA certificate is public, so it is a plain setting.
     */
    public @NonNull String getTlsServerCaCertificate() {
        return tlsServerCaCertificate == null ? "" : tlsServerCaCertificate;
    }

    /** @param pem PEM certificate(s) of the server CA; empty for the JVM's default trust store */
    @DataBoundSetter
    public void setTlsServerCaCertificate(String pem) {
        this.tlsServerCaCertificate = Util.fixNull(pem).trim();
        save();
    }

    /**
     * @return ID of the certificate credential (client certificate and key) the adapter presents
     *     for mutual TLS; empty for none. The key itself stays in the credential store.
     */
    public @NonNull String getTlsClientCredentialsId() {
        return tlsClientCredentialsId == null ? "" : tlsClientCredentialsId;
    }

    /** @param id ID of a certificate credential, or empty */
    @DataBoundSetter
    public void setTlsClientCredentialsId(String id) {
        this.tlsClientCredentialsId = Util.fixNull(id).trim();
        save();
    }

    /**
     * @return whether plaintext is allowed to a non-loopback address. Insecure; matches the
     *     service's {@code allow_plaintext}. Default: off.
     */
    public boolean isAllowPlaintext() {
        return allowPlaintext;
    }

    /** @param allowPlaintext whether plaintext is allowed to a non-loopback address (insecure) */
    @DataBoundSetter
    public void setAllowPlaintext(boolean allowPlaintext) {
        this.allowPlaintext = allowPlaintext;
        save();
    }

    private static double clampPercent(double v) {
        return Double.isNaN(v) ? 0 : Math.max(0, Math.min(100, v));
    }

    /**
     * The stage in force: the configured {@link #getMode()}, or lower after an automatic rollback.
     *
     * @return the effective mode
     */
    public @NonNull Mode getEffectiveMode() {
        Mode m = getMode();
        Mode r = rolledBackTo;
        return r != null && r.ordinal() < m.ordinal() ? r : m;
    }

    /** @return the stage the adapter rolled back to, or null if no rollback is in force */
    public Mode getRolledBackTo() {
        Mode r = rolledBackTo;
        return r != null && r.ordinal() < getMode().ordinal() ? r : null;
    }

    /** @return why the last automatic rollback happened, or null */
    public String getRollbackReason() {
        return getRolledBackTo() == null ? null : rollbackReason;
    }

    /** @return when the last automatic rollback happened (epoch millis), or 0 */
    public long getRollbackTime() {
        return getRolledBackTo() == null ? 0 : rollbackTime;
    }

    /** Records an automatic rollback. Called off any Jenkins lock; only writes the config file. */
    synchronized void rollBack(@NonNull Mode from, @NonNull Mode to, @NonNull String why) {
        if (getEffectiveMode() != from) {
            return; // someone else already rolled back
        }
        rolledBackTo = to;
        rollbackReason = "Rolled back from " + from + " to " + to + ": " + why;
        rollbackTime = System.currentTimeMillis();
        save();
    }

    /** Clears a rollback (administrator action). */
    synchronized void clearRollback() {
        rolledBackTo = null;
        rollbackReason = null;
        rollbackTime = 0;
        save();
    }

    /** @return true if the adapter is on and has an address */
    public boolean isActive() {
        return isEnabled() && !getAddress().isEmpty();
    }

    @Override
    public boolean configure(StaplerRequest2 req, JSONObject json) throws FormException {
        // Unchecked boxes are missing from the form: reset to defaults before binding.
        enabled = false;
        autoRollback = false;
        tlsEnabled = false;
        allowPlaintext = false;
        req.bindJSON(this, json);
        save();
        LogdConnection.get().probeAsync();
        return true;
    }

    /** @return the rollback guard, for the configuration page */
    public MigrationGuard getGuard() {
        return MigrationGuard.get();
    }

    /** @return the counters of the shadow comparison, for the configuration page */
    public ShadowStats getStats() {
        return ShadowStats.get();
    }

    /**
     * Shown under the "enabled" checkbox when the service fails the minimum-version check.
     *
     * @param value the checkbox value
     * @return the result
     */
    @POST
    public FormValidation doCheckEnabled(@QueryParameter boolean value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String health = LogdConnection.get().describeHealth();
        if (value && health.startsWith(LogdConnection.Health.INCOMPATIBLE.name())) {
            return FormValidation.error("Not enabled in practice: " + health
                    + ". Builds use stock log storage until jr-logd is upgraded.");
        }
        return FormValidation.ok();
    }

    /** @return the last known health of jr-logd, for the configuration page */
    public String getHealth() {
        return LogdConnection.get().describeHealth();
    }

    /**
     * Form helper for the mode drop-down.
     *
     * @return the modes
     */
    public ListBoxModel doFillModeItems() {
        ListBoxModel items = new ListBoxModel();
        items.add("Shadow (stock storage is the source of truth; copy to jr-logd)", Mode.SHADOW.name());
        items.add("Verify (stage 2: also compare reads with jr-logd)", Mode.VERIFY.name());
        items.add("Primary (read verified logs from jr-logd; stock copy kept)", Mode.PRIMARY.name());
        return items;
    }

    /**
     * Form validation for the address.
     *
     * @param value the address
     * @return the result
     */
    @POST
    public FormValidation doCheckAddress(@QueryParameter String value, @QueryParameter boolean tlsEnabled,
            @QueryParameter boolean allowPlaintext) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String v = Util.fixNull(value).trim();
        if (v.isEmpty()) {
            return FormValidation.warning("Required when the adapter is enabled.");
        }
        if (v.chars().anyMatch(Character::isWhitespace)) {
            return FormValidation.error("The address must not contain spaces.");
        }
        if (!tlsEnabled && !LogdChannels.isLoopback(v)) {
            return allowPlaintext
                    ? FormValidation.warning("Plaintext to a non-loopback address: log data and calls are not "
                            + "protected on the network.")
                    : FormValidation.error("Not a loopback address: turn on TLS, or tick \"Allow plaintext\".");
        }
        return FormValidation.ok();
    }

    /**
     * Shown under "Allow plaintext": the setting is insecure.
     *
     * @param value the checkbox value
     * @return a warning when ticked
     */
    @POST
    public FormValidation doCheckAllowPlaintext(@QueryParameter boolean value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        return value
                ? FormValidation.warning("Insecure: anyone on the network path can read and change log data "
                        + "and calls. Use only on a trusted network.")
                : FormValidation.ok();
    }

    /**
     * Checks that the server CA field holds PEM certificates.
     *
     * @param value the PEM text
     * @return the result
     */
    @POST
    public FormValidation doCheckTlsServerCaCertificate(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String v = Util.fixNull(value).trim();
        if (v.isEmpty()) {
            return FormValidation.ok("Empty: the JVM's default trust store is used.");
        }
        try {
            int n = LogdChannels.parseCertificates(v).size();
            return FormValidation.ok(n + (n == 1 ? " certificate." : " certificates."));
        } catch (java.security.cert.CertificateException e) {
            return FormValidation.error("Not a PEM certificate: " + e.getMessage());
        }
    }

    /**
     * Lists certificate credentials (client certificate and key) for mutual TLS.
     *
     * @param value the current value
     * @return the items
     */
    @POST
    public ListBoxModel doFillTlsClientCredentialsIdItems(@QueryParameter String value) {
        if (!Jenkins.get().hasPermission(Jenkins.ADMINISTER)) {
            return new StandardListBoxModel().includeCurrentValue(Util.fixNull(value));
        }
        return new StandardListBoxModel()
                .includeEmptyValue()
                .includeAs(ACL.SYSTEM2, Jenkins.get(), StandardCertificateCredentials.class)
                .includeCurrentValue(Util.fixNull(value));
    }

    /**
     * Checks that the chosen credential exists.
     *
     * @param value the credential ID
     * @param tlsEnabled whether TLS is on in the form
     * @return the result
     */
    @POST
    public FormValidation doCheckTlsClientCredentialsId(@QueryParameter String value, @QueryParameter boolean tlsEnabled) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String v = Util.fixNull(value).trim();
        if (v.isEmpty()) {
            return FormValidation.ok("No client certificate: works only if jr-logd has no client_ca_file.");
        }
        if (!tlsEnabled) {
            return FormValidation.warning("Ignored while TLS is off.");
        }
        return LogdChannels.lookup(v) == null
                ? FormValidation.error("No certificate credential with this ID.")
                : FormValidation.ok();
    }

    /**
     * Form validation for a percentage.
     *
     * @param value the value
     * @return the result
     */
    @POST
    public FormValidation doCheckMismatchThresholdPercent(@QueryParameter String value) {
        return checkPercent(value);
    }

    /**
     * Form validation for a percentage.
     *
     * @param value the value
     * @return the result
     */
    @POST
    public FormValidation doCheckIncompleteThresholdPercent(@QueryParameter String value) {
        return checkPercent(value);
    }

    private static FormValidation checkPercent(String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        try {
            double v = Double.parseDouble(Util.fixNull(value).trim());
            return v >= 0 && v <= 100 ? FormValidation.ok() : FormValidation.error("Must be between 0 and 100.");
        } catch (NumberFormatException e) {
            return FormValidation.error("Must be a number between 0 and 100.");
        }
    }

    /**
     * Form validation for the deadline.
     *
     * @param value the deadline in seconds
     * @return the result
     */
    @POST
    public FormValidation doCheckDeadlineSeconds(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        try {
            int v = Integer.parseInt(Util.fixNull(value).trim());
            if (v < 1 || v > MAX_DEADLINE_SECONDS) {
                return FormValidation.error("Must be between 1 and " + MAX_DEADLINE_SECONDS + " seconds.");
            }
            return FormValidation.ok();
        } catch (NumberFormatException e) {
            return FormValidation.error("Must be a whole number of seconds.");
        }
    }

    /**
     * "Test connection" button: one probe call with the configured deadline, using the TLS
     * settings typed in the form. Runs in the HTTP request thread, which holds no Jenkins lock.
     *
     * @param address the address typed in the form
     * @param deadlineSeconds the deadline typed in the form
     * @param tlsEnabled whether TLS is on in the form
     * @param tlsServerCaCertificate the server CA typed in the form
     * @param tlsClientCredentialsId the client certificate credential chosen in the form
     * @param allowPlaintext whether plaintext to a non-loopback address is allowed in the form
     * @return the result
     */
    @POST
    public FormValidation doTestConnection(@QueryParameter String address, @QueryParameter int deadlineSeconds,
            @QueryParameter boolean tlsEnabled, @QueryParameter String tlsServerCaCertificate,
            @QueryParameter String tlsClientCredentialsId, @QueryParameter boolean allowPlaintext) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String a = Util.fixNull(address).trim();
        if (a.isEmpty()) {
            return FormValidation.error("Enter an address first.");
        }
        int d = deadlineSeconds <= 0 ? DEFAULT_DEADLINE_SECONDS : Math.min(deadlineSeconds, MAX_DEADLINE_SECONDS);
        LogdChannels.Settings s = new LogdChannels.Settings(a, tlsEnabled, Util.fixNull(tlsServerCaCertificate).trim(),
                Util.fixNull(tlsClientCredentialsId).trim(), allowPlaintext);
        String problem = LogdConnection.get().probeOnce(s, d);
        if (problem == null) {
            return FormValidation.ok("jr-logd is reachable (" + s.describe() + "), serving, and supports "
                    + LogdConnection.REQUIRED_API + ".");
        }
        return FormValidation.error(problem.startsWith(LogdConnection.INCOMPATIBLE)
                ? problem + ". The adapter stays inactive (stock log storage) until jr-logd is upgraded."
                : problem);
    }
}
