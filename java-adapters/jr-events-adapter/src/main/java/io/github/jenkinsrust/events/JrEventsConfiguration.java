package io.github.jenkinsrust.events;

import com.cloudbees.plugins.credentials.CredentialsMatchers;
import com.cloudbees.plugins.credentials.CredentialsProvider;
import com.cloudbees.plugins.credentials.common.StandardListBoxModel;
import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.Util;
import hudson.security.ACL;
import hudson.util.FormValidation;
import hudson.util.ListBoxModel;
import io.github.jenkinsrust.common.AbstractServiceConfiguration;
import io.github.jenkinsrust.common.GrpcChannels;
import io.github.jenkinsrust.common.MigrationLadder;
import io.github.jenkinsrust.common.ServiceConnection;
import java.net.URI;
import java.net.URISyntaxException;
import java.util.Collections;
import java.util.Locale;
import jenkins.model.Jenkins;
import org.jenkinsci.Symbol;
import org.jenkinsci.plugins.plaincredentials.StringCredentials;
import org.kohsuke.stapler.DataBoundSetter;
import org.kohsuke.stapler.QueryParameter;
import org.kohsuke.stapler.verb.POST;

/**
 * Global settings for the jr-events adapter, in <b>Manage Jenkins → System</b> and in
 * Configuration as Code under {@code unclassified: jrEvents:}.
 *
 * <p>The connection settings ({@code enabled}, {@code address}, {@code deadlineSeconds} and the TLS
 * settings) and their form checks are inherited from {@link AbstractServiceConfiguration}
 * (jr-common-adapter). This class name is the saved file's name and root element
 * ({@code io.github.jenkinsrust.events.JrEventsConfiguration.xml}), so it must never change;
 * neither may the field names, which are the saved element names and JCasC keys.
 *
 * <p>The adapter is <b>off by default</b>. While it is off it makes no gRPC call, installs no
 * servlet filter, and starts no thread: webhooks reach the SCM plugin endpoints as in stock
 * Jenkins.
 */
@Extension
@Symbol("jrEvents")
public class JrEventsConfiguration extends AbstractServiceConfiguration {

    /** Default and largest {@code max_in_flight} asked for (the service caps it at 1024). */
    static final int DEFAULT_MAX_IN_FLIGHT = 64;
    static final int MAX_MAX_IN_FLIGHT = 1024;
    /** Default and largest timeout of one forwarded HTTP request, in seconds. */
    static final int DEFAULT_FORWARD_TIMEOUT_SECONDS = 30;
    static final int MAX_FORWARD_TIMEOUT_SECONDS = 300;
    /** Default and largest number of forwarder threads. */
    static final int DEFAULT_FORWARD_CONCURRENCY = 8;
    static final int MAX_FORWARD_CONCURRENCY = 64;

    private Mode mode = Mode.OBSERVE;
    private boolean autoRollback = true;
    private double mismatchThresholdPercent = 0.0;
    private double incompleteThresholdPercent = 5.0;
    private int minEventsForRates = 20;
    private int maxInFlight = DEFAULT_MAX_IN_FLIGHT;
    private String forwardBaseUrl = "";
    private int forwardTimeoutSeconds = DEFAULT_FORWARD_TIMEOUT_SECONDS;
    private int forwardConcurrency = DEFAULT_FORWARD_CONCURRENCY;
    private String githubPath = "";
    private String gitlabPath = "";
    private String giteaPath = "";
    private String bitbucketPath = "";
    private String gitlabTokenCredentialsId = "";

    // Rollback state: written by EventsMigrationGuard, cleared by an administrator. Not settable
    // from JCasC on purpose (no setters): it records what happened, it is not configuration.
    private Mode rolledBackTo;
    private String rollbackReason;
    private long rollbackTime;

    /** Loads the saved settings. */
    public JrEventsConfiguration() {
        load();
    }

    /** @return the singleton instance */
    public static @NonNull JrEventsConfiguration get() {
        return ExtensionList.lookupSingleton(JrEventsConfiguration.class);
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return EventsConnection.get();
    }

    @Override
    protected @NonNull String serviceName() {
        return EventsConnection.SERVICE;
    }

    @Override
    protected @NonNull String fallbackDescription() {
        return "the stock webhook endpoints only";
    }

    @Override
    protected @NonNull String protectedDataDescription() {
        return "webhook payloads";
    }

    /**
     * Every setter saves; after a save the subscriber re-reads the settings (starts, stops, or
     * reconnects). Never does network I/O here.
     */
    @Override
    public synchronized void save() {
        super.save();
        EventsSubscriber.reconcileIfRunning();
    }

    /** @return the migration stage the adapter runs in. Default: {@link Mode#OBSERVE}. */
    public @NonNull Mode getMode() {
        return mode == null ? Mode.OBSERVE : mode;
    }

    /** @param mode migration stage; {@code null} means {@link Mode#OBSERVE} */
    @DataBoundSetter
    public void setMode(Mode mode) {
        this.mode = mode == null ? Mode.OBSERVE : mode;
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

    /**
     * @return rate (percent) of forwards the endpoint rejected (4xx), or of compared events that
     *     differ, above which the adapter rolls back. Default 0: any.
     */
    public double getMismatchThresholdPercent() {
        return mismatchThresholdPercent;
    }

    /** @param value percent, 0 to 100; other values are clamped */
    @DataBoundSetter
    public void setMismatchThresholdPercent(double value) {
        this.mismatchThresholdPercent = clampPercent(value);
        save();
    }

    /** @return rate (percent) of forwards that failed (5xx, timeout, I/O) above which the adapter rolls back. Default 5. */
    public double getIncompleteThresholdPercent() {
        return incompleteThresholdPercent;
    }

    /** @param value percent, 0 to 100; other values are clamped */
    @DataBoundSetter
    public void setIncompleteThresholdPercent(double value) {
        this.incompleteThresholdPercent = clampPercent(value);
        save();
    }

    /** @return forward outcomes needed before the failure rate is judged. Default 20. */
    public int getMinEventsForRates() {
        return Math.max(1, minEventsForRates);
    }

    /** @param value forward outcomes needed before the failure rate is judged (at least 1) */
    @DataBoundSetter
    public void setMinEventsForRates(int value) {
        this.minEventsForRates = Math.max(1, value);
        save();
    }

    /** @return the {@code max_in_flight} asked for when subscribing, 1 to 1024. Default 64. */
    public int getMaxInFlight() {
        return clampInFlight(maxInFlight);
    }

    /** @param value unacknowledged events at most, 1 to 1024; other values are clamped */
    @DataBoundSetter
    public void setMaxInFlight(int value) {
        this.maxInFlight = clampInFlight(value);
        save();
    }

    private static int clampInFlight(int v) {
        return v <= 0 ? DEFAULT_MAX_IN_FLIGHT : Math.min(v, MAX_MAX_IN_FLIGHT);
    }

    /**
     * @return base URL forwarded webhooks are posted to, for example {@code http://localhost:8080/};
     *     empty means the Jenkins URL (Manage Jenkins → System → Jenkins URL)
     */
    public @NonNull String getForwardBaseUrl() {
        return forwardBaseUrl == null ? "" : forwardBaseUrl;
    }

    /** @param url base URL of this controller as seen from itself, or empty for the Jenkins URL */
    @DataBoundSetter
    public void setForwardBaseUrl(String url) {
        this.forwardBaseUrl = Util.fixNull(url).trim();
        save();
    }

    /** @return timeout of one forwarded HTTP request, in seconds. Default 30. */
    public int getForwardTimeoutSeconds() {
        return forwardTimeoutSeconds <= 0 ? DEFAULT_FORWARD_TIMEOUT_SECONDS
                : Math.min(forwardTimeoutSeconds, MAX_FORWARD_TIMEOUT_SECONDS);
    }

    /** @param value timeout of one forwarded request, 1 to 300 seconds; other values are clamped */
    @DataBoundSetter
    public void setForwardTimeoutSeconds(int value) {
        this.forwardTimeoutSeconds = value <= 0 ? DEFAULT_FORWARD_TIMEOUT_SECONDS
                : Math.min(value, MAX_FORWARD_TIMEOUT_SECONDS);
        save();
    }

    /**
     * @return how many events are handled at once, 1 to 64. Events of one repository are always
     *     handled one at a time, in queue order; this many repositories proceed in parallel.
     *     Default 8.
     */
    public int getForwardConcurrency() {
        return clampConcurrency(forwardConcurrency);
    }

    /** @param value forwarder threads, 1 to 64; other values are clamped (0 or less means the default) */
    @DataBoundSetter
    public void setForwardConcurrency(int value) {
        this.forwardConcurrency = clampConcurrency(value);
        save();
    }

    private static int clampConcurrency(int v) {
        return v <= 0 ? DEFAULT_FORWARD_CONCURRENCY : Math.min(v, MAX_FORWARD_CONCURRENCY);
    }

    /** @return GitHub endpoint path below the base URL, for example {@code github-webhook/}; empty for none */
    public @NonNull String getGithubPath() {
        return Providers.normalisePath(githubPath);
    }

    /** @param path endpoint path, or empty */
    @DataBoundSetter
    public void setGithubPath(String path) {
        this.githubPath = Providers.normalisePath(path);
        save();
    }

    /** @return GitLab endpoint path below the base URL; empty for none */
    public @NonNull String getGitlabPath() {
        return Providers.normalisePath(gitlabPath);
    }

    /** @param path endpoint path, or empty */
    @DataBoundSetter
    public void setGitlabPath(String path) {
        this.gitlabPath = Providers.normalisePath(path);
        save();
    }

    /** @return Gitea endpoint path below the base URL; empty for none */
    public @NonNull String getGiteaPath() {
        return Providers.normalisePath(giteaPath);
    }

    /** @param path endpoint path, or empty */
    @DataBoundSetter
    public void setGiteaPath(String path) {
        this.giteaPath = Providers.normalisePath(path);
        save();
    }

    /** @return Bitbucket endpoint path below the base URL; empty for none */
    public @NonNull String getBitbucketPath() {
        return Providers.normalisePath(bitbucketPath);
    }

    /** @param path endpoint path, or empty */
    @DataBoundSetter
    public void setBitbucketPath(String path) {
        this.bitbucketPath = Providers.normalisePath(path);
        save();
    }

    /**
     * @return ID of a secret text credential holding the GitLab webhook token, sent as
     *     {@code X-Gitlab-Token} on forwarded GitLab webhooks (jr-events never stores the token);
     *     empty for none
     */
    public @NonNull String getGitlabTokenCredentialsId() {
        return gitlabTokenCredentialsId == null ? "" : gitlabTokenCredentialsId;
    }

    /** @param id ID of a secret text credential, or empty */
    @DataBoundSetter
    public void setGitlabTokenCredentialsId(String id) {
        this.gitlabTokenCredentialsId = Util.fixNull(id).trim();
        save();
    }

    /** @return the secret text credential with this ID visible to the system, or null */
    @CheckForNull
    static StringCredentials lookupToken(@NonNull String id) {
        if (id.isEmpty()) {
            return null;
        }
        return CredentialsMatchers.firstOrNull(
                CredentialsProvider.lookupCredentialsInItemGroup(StringCredentials.class, Jenkins.get(),
                        ACL.SYSTEM2, Collections.emptyList()),
                CredentialsMatchers.withId(id));
    }

    /**
     * The base URL forwards go to: {@link #getForwardBaseUrl()}, else the Jenkins URL. Ends with
     * a slash.
     *
     * @return the base URL, or null if neither is set
     */
    @CheckForNull
    String effectiveForwardBaseUrl() {
        String base = getForwardBaseUrl();
        if (base.isEmpty()) {
            base = Util.fixNull(Jenkins.get().getRootUrl());
        }
        if (base.isEmpty()) {
            return null;
        }
        return base.endsWith("/") ? base : base + "/";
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
        return MigrationLadder.effective(getMode(), rolledBackTo);
    }

    /** @return the stage the adapter rolled back to, or null if no rollback is in force */
    @CheckForNull
    public Mode getRolledBackTo() {
        return MigrationLadder.rollbackInForce(getMode(), rolledBackTo);
    }

    /** @return why the last automatic rollback happened, or null */
    @CheckForNull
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

    @Override
    protected void resetCheckboxesBeforeBind() {
        autoRollback = false;
    }

    /** @return the rollback guard, for the configuration page */
    public EventsMigrationGuard getGuard() {
        return EventsMigrationGuard.get();
    }

    /** @return the counters since start, for the configuration page */
    public String getStats() {
        return EventsStats.get().describe();
    }

    /** @return the last GetStatus answer, for the configuration page */
    public String getServiceStatus() {
        return EventsStatusPoller.lastStatus();
    }

    /**
     * Form helper for the mode drop-down.
     *
     * @return the modes
     */
    public ListBoxModel doFillModeItems() {
        ListBoxModel items = new ListBoxModel();
        items.add("Observe (stock endpoints stay in use; count and compare, never forward)", Mode.OBSERVE.name());
        items.add("Deliver (forward queued webhooks to the configured endpoints)", Mode.DELIVER.name());
        items.add("Native (fire SCM events built by installed factories; forward the rest)", Mode.NATIVE.name());
        return items;
    }

    /**
     * Warns about double builds in deliver mode.
     *
     * @param value the mode
     * @return the result
     */
    @POST
    public FormValidation doCheckMode(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String twice = "Point the SCM webhooks only at jr-events (jr-events mode = deliver). "
                + "If the providers still also call the stock endpoints, every push is handled twice.";
        if (Mode.DELIVER.name().equals(value)) {
            return FormValidation.warning(twice);
        }
        if (Mode.NATIVE.name().equals(value)) {
            int factories = NativeDelivery.factoryCount();
            String which = factories < 0 ? "The scm-api plugin is not active, so every webhook is forwarded as in Deliver."
                    : factories == 0 ? "No native event factory is installed, so every webhook is forwarded as in Deliver."
                    : factories + " native event factory extension(s) installed; webhooks none of them takes are forwarded.";
            return FormValidation.warning(twice + " " + which + " SCM plugins do not check the signature of a "
                    + "natively delivered webhook (jr-events did): use mutual TLS to jr-events.");
        }
        return FormValidation.ok();
    }

    /**
     * Form validation for the forward base URL.
     *
     * @param value the URL
     * @return the result
     */
    @POST
    public FormValidation doCheckForwardBaseUrl(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String v = Util.fixNull(value).trim();
        if (v.isEmpty()) {
            return Jenkins.get().getRootUrl() == null
                    ? FormValidation.warning("Empty and no Jenkins URL is set: nothing can be forwarded.")
                    : FormValidation.ok("Empty: the Jenkins URL is used.");
        }
        try {
            URI u = new URI(v);
            String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
            if (!scheme.equals("http") && !scheme.equals("https") || u.getHost() == null) {
                return FormValidation.error("Must be an http:// or https:// URL.");
            }
            if (scheme.equals("http") && !GrpcChannels.isLoopback(u.getHost() + (u.getPort() < 0 ? "" : ":" + u.getPort()))) {
                return FormValidation.warning("Plain HTTP to a non-loopback host: webhook payloads cross the network unencrypted.");
            }
            return FormValidation.ok();
        } catch (URISyntaxException e) {
            return FormValidation.error("Not a URL: " + e.getMessage());
        }
    }

    /**
     * Lists secret text credentials for the GitLab token.
     *
     * @param value the current value
     * @return the items
     */
    @POST
    public ListBoxModel doFillGitlabTokenCredentialsIdItems(@QueryParameter String value) {
        if (!Jenkins.get().hasPermission(Jenkins.ADMINISTER)) {
            return new StandardListBoxModel().includeCurrentValue(Util.fixNull(value));
        }
        return new StandardListBoxModel()
                .includeEmptyValue()
                .includeAs(ACL.SYSTEM2, Jenkins.get(), StringCredentials.class)
                .includeCurrentValue(Util.fixNull(value));
    }

    /**
     * Checks that the chosen GitLab token credential exists.
     *
     * @param value the credential ID
     * @return the result
     */
    @POST
    public FormValidation doCheckGitlabTokenCredentialsId(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        String v = Util.fixNull(value).trim();
        if (v.isEmpty()) {
            return FormValidation.ok("No token: forwarded GitLab webhooks carry no X-Gitlab-Token.");
        }
        return lookupToken(v) == null ? FormValidation.error("No secret text credential with this ID.") : FormValidation.ok();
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
}
