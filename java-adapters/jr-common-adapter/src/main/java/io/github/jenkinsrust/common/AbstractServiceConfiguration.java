package io.github.jenkinsrust.common;

import com.cloudbees.plugins.credentials.common.StandardCertificateCredentials;
import com.cloudbees.plugins.credentials.common.StandardListBoxModel;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Util;
import hudson.security.ACL;
import hudson.util.FormValidation;
import hudson.util.ListBoxModel;
import java.security.cert.CertificateException;
import jenkins.model.GlobalConfiguration;
import jenkins.model.Jenkins;
import net.sf.json.JSONObject;
import org.kohsuke.stapler.DataBoundSetter;
import org.kohsuke.stapler.QueryParameter;
import org.kohsuke.stapler.StaplerRequest2;
import org.kohsuke.stapler.verb.POST;

/**
 * The connection settings every adapter has, in <b>Manage Jenkins → System</b> and in
 * Configuration as Code: on/off, address, deadline, TLS, mutual TLS and the plaintext rule.
 *
 * <p>An adapter's global configuration extends this class and adds its own settings. It keeps
 * its own {@code @Extension}, {@code @Symbol}, class name (and so the saved XML file name and root
 * element), {@code config.jelly} and help files. The fields here are saved under the same element
 * names as if the subclass declared them, so moving a setting here keeps old XML and JCasC valid.
 *
 * <p>Every adapter is <b>off by default</b>.
 */
public abstract class AbstractServiceConfiguration extends GlobalConfiguration {

    /** Default deadline for one gRPC call, in seconds (docs/03-architecture.md §3.7). */
    public static final int DEFAULT_DEADLINE_SECONDS = 5;

    /** Largest deadline accepted for one gRPC call, in seconds. */
    public static final int MAX_DEADLINE_SECONDS = 300;

    private boolean enabled;
    private String address = "";
    private int deadlineSeconds = DEFAULT_DEADLINE_SECONDS;
    private boolean tlsEnabled;
    private String tlsServerCaCertificate = "";
    private String tlsClientCredentialsId = "";
    private boolean allowPlaintext;

    /** @return the adapter's connection, for health and "Test connection" */
    protected abstract @NonNull ServiceConnection connection();

    /** @return the service's name in messages, for example {@code jr-logd} */
    protected abstract @NonNull String serviceName();

    /** @return what users get while the adapter is not in use, for example "stock log storage" */
    protected abstract @NonNull String fallbackDescription();

    /** @return what plaintext exposes besides the calls, for example "log data" */
    protected @NonNull String protectedDataDescription() {
        return "data";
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

    /** @return the gRPC target of the service, for example {@code jr-logd:50051}; empty if unset */
    public @NonNull String getAddress() {
        return address == null ? "" : address;
    }

    /** @param address gRPC target of the service ({@code host:port} or a gRPC target URI) */
    @DataBoundSetter
    public void setAddress(String address) {
        this.address = Util.fixNull(address).trim();
        save();
    }

    /** @return the deadline for each gRPC call, in seconds */
    public int getDeadlineSeconds() {
        return clampDeadline(deadlineSeconds);
    }

    /** @param deadlineSeconds deadline for each gRPC call, 1 to 300 seconds; other values are clamped */
    @DataBoundSetter
    public void setDeadlineSeconds(int deadlineSeconds) {
        this.deadlineSeconds = clampDeadline(deadlineSeconds);
        save();
    }

    /**
     * @param seconds a deadline
     * @return the default for values of 0 or less, otherwise at most {@link #MAX_DEADLINE_SECONDS}
     */
    public static int clampDeadline(int seconds) {
        return seconds <= 0 ? DEFAULT_DEADLINE_SECONDS : Math.min(seconds, MAX_DEADLINE_SECONDS);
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
     * @return PEM certificate(s) of the CA that signs the service's server certificate; empty
     *     means the JVM's default trust store. A CA certificate is public, so it is a plain setting.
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

    /** @return true if the adapter is on and has an address */
    public boolean isActive() {
        return isEnabled() && !getAddress().isEmpty();
    }

    /** @return the settings the channel is built from */
    public @NonNull ChannelSettings channelSettings() {
        return new ChannelSettings(getAddress(), isTlsEnabled(), getTlsServerCaCertificate(),
                getTlsClientCredentialsId(), isAllowPlaintext());
    }

    /**
     * Unchecked boxes are missing from the form: a subclass resets its own checkboxes to false
     * here, before the form is bound. The connection checkboxes are reset already.
     */
    protected void resetCheckboxesBeforeBind() {}

    @Override
    public boolean configure(StaplerRequest2 req, JSONObject json) throws FormException {
        // Unchecked boxes are missing from the form: reset to defaults before binding.
        enabled = false;
        tlsEnabled = false;
        allowPlaintext = false;
        resetCheckboxesBeforeBind();
        req.bindJSON(this, json);
        save();
        connection().probeAsync();
        return true;
    }

    /** @return the last known health of the service, for the configuration page */
    public String getHealth() {
        return connection().describeHealth();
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
        String health = connection().describeHealth();
        if (value && health.startsWith(ServiceHealth.INCOMPATIBLE.name())) {
            return FormValidation.error("Not enabled in practice: " + health
                    + ". Builds use " + fallbackDescription() + " until " + serviceName() + " is upgraded.");
        }
        return FormValidation.ok();
    }

    /**
     * Form validation for the address.
     *
     * @param value the address
     * @param tlsEnabled whether TLS is on in the form
     * @param allowPlaintext whether plaintext to a non-loopback address is allowed in the form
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
        if (!tlsEnabled && !GrpcChannels.isLoopback(v)) {
            return allowPlaintext
                    ? FormValidation.warning("Plaintext to a non-loopback address: " + protectedDataDescription()
                            + " and calls are not protected on the network.")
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
                ? FormValidation.warning("Insecure: anyone on the network path can read and change "
                        + protectedDataDescription() + " and calls. Use only on a trusted network.")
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
            int n = GrpcChannels.parseCertificates(v).size();
            return FormValidation.ok(n + (n == 1 ? " certificate." : " certificates."));
        } catch (CertificateException e) {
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
            return FormValidation.ok("No client certificate: works only if " + serviceName() + " has no client_ca_file.");
        }
        if (!tlsEnabled) {
            return FormValidation.warning("Ignored while TLS is off.");
        }
        return GrpcChannels.lookup(v) == null
                ? FormValidation.error("No certificate credential with this ID.")
                : FormValidation.ok();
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
     * "Test connection" button: one probe with the given deadline, using the TLS settings typed in
     * the form. Runs in the HTTP request thread, which holds no Jenkins lock.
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
        ChannelSettings s = new ChannelSettings(a, tlsEnabled, Util.fixNull(tlsServerCaCertificate).trim(),
                Util.fixNull(tlsClientCredentialsId).trim(), allowPlaintext);
        ServiceConnection conn = connection();
        String problem = conn.probeOnce(s, clampDeadline(deadlineSeconds));
        if (problem == null) {
            return FormValidation.ok(serviceName() + " is reachable (" + s.describe() + "), serving, and supports "
                    + conn.requiredApi() + ".");
        }
        return FormValidation.error(problem.startsWith(conn.incompatiblePrefix())
                ? problem + ". The adapter stays inactive (" + fallbackDescription() + ") until "
                        + serviceName() + " is upgraded."
                : problem);
    }
}
