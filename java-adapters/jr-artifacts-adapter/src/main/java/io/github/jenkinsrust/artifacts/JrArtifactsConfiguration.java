package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.Util;
import hudson.util.FormValidation;
import hudson.util.ListBoxModel;
import io.github.jenkinsrust.common.AbstractServiceConfiguration;
import io.github.jenkinsrust.common.MigrationLadder;
import io.github.jenkinsrust.common.ServiceConnection;
import jenkins.model.ArtifactManagerConfiguration;
import jenkins.model.ArtifactManagerFactory;
import jenkins.model.Jenkins;
import org.jenkinsci.Symbol;
import org.kohsuke.stapler.DataBoundSetter;
import org.kohsuke.stapler.QueryParameter;
import org.kohsuke.stapler.verb.POST;

/**
 * Global settings for the jr-artifacts adapter, in <b>Manage Jenkins → System</b> and in
 * Configuration as Code under {@code unclassified: jrArtifacts:}.
 *
 * <p>The connection settings ({@code enabled}, {@code address}, {@code deadlineSeconds} and the
 * TLS settings) and their form checks are inherited from {@link AbstractServiceConfiguration}
 * (jr-common-adapter). This class name is the saved file's name and root element
 * ({@code io.github.jenkinsrust.artifacts.JrArtifactsConfiguration.xml}), so it must never change.
 *
 * <p>The adapter is <b>off by default</b>. It takes part only while it is enabled <em>and</em>
 * {@link JrArtifactManagerFactory} is listed under <b>Artifact Management for Builds</b>
 * ({@code unclassified: artifactManager: artifactManagerFactories:} in JCasC). Otherwise builds use
 * the stock artifact manager, unchanged.
 */
@Extension
@Symbol("jrArtifacts")
public class JrArtifactsConfiguration extends AbstractServiceConfiguration {

    /** Default deadline of one {@code Upload} stream (one whole file), in seconds. */
    public static final int DEFAULT_TRANSFER_DEADLINE_SECONDS = 600;
    /** Largest deadline accepted for one {@code Upload} stream, in seconds (6 hours). */
    public static final int MAX_TRANSFER_DEADLINE_SECONDS = 21600;

    private Mode mode = Mode.SHADOW;
    private int transferDeadlineSeconds = DEFAULT_TRANSFER_DEADLINE_SECONDS;
    private boolean autoRollback = true;
    private double mismatchThresholdPercent = 0.0;
    private double incompleteThresholdPercent = 1.0;
    private int minBuildsForRates = 20;

    // Rollback state: written by ArtifactsMigrationGuard, cleared by an administrator. Not settable
    // from JCasC on purpose (no setters): it records what happened, it is not configuration.
    private Mode rolledBackTo;
    private String rollbackReason;
    private long rollbackTime;

    /** Loads the saved settings. */
    public JrArtifactsConfiguration() {
        load();
    }

    /** @return the singleton instance */
    public static @NonNull JrArtifactsConfiguration get() {
        return ExtensionList.lookupSingleton(JrArtifactsConfiguration.class);
    }

    @Override
    protected @NonNull ServiceConnection connection() {
        return ArtifactsConnection.get();
    }

    @Override
    protected @NonNull String serviceName() {
        return ArtifactsConnection.SERVICE;
    }

    @Override
    protected @NonNull String fallbackDescription() {
        return "the stock artifact manager";
    }

    @Override
    protected @NonNull String protectedDataDescription() {
        return "artifact data and write tokens";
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

    /** @return the deadline of one {@code Upload} stream, in seconds. Default 600. */
    public int getTransferDeadlineSeconds() {
        return clampTransfer(transferDeadlineSeconds);
    }

    /** @param seconds deadline of one {@code Upload} stream, 1 to 21600 seconds; other values are clamped */
    @DataBoundSetter
    public void setTransferDeadlineSeconds(int seconds) {
        this.transferDeadlineSeconds = clampTransfer(seconds);
        save();
    }

    private static int clampTransfer(int seconds) {
        return seconds <= 0 ? DEFAULT_TRANSFER_DEADLINE_SECONDS : Math.min(seconds, MAX_TRANSFER_DEADLINE_SECONDS);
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
    public Mode getRolledBackTo() {
        return MigrationLadder.rollbackInForce(getMode(), rolledBackTo);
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

    @Override
    protected void resetCheckboxesBeforeBind() {
        autoRollback = false;
    }

    /**
     * @return whether {@link JrArtifactManagerFactory} is listed under <b>Artifact Management for
     *     Builds</b>; without it the adapter never takes part, even when enabled
     */
    public boolean isFactoryListed() {
        for (ArtifactManagerFactory f : ArtifactManagerConfiguration.get().getArtifactManagerFactories()) {
            if (f instanceof JrArtifactManagerFactory) {
                return true;
            }
        }
        return false;
    }

    /** @return the rollback guard, for the configuration page */
    public ArtifactsMigrationGuard getGuard() {
        return ArtifactsMigrationGuard.get();
    }

    /** @return the counters, for the configuration page */
    public ArtifactsStats getStats() {
        return ArtifactsStats.get();
    }

    /**
     * Form helper for the mode drop-down.
     *
     * @return the modes
     */
    public ListBoxModel doFillModeItems() {
        ListBoxModel items = new ListBoxModel();
        items.add("Shadow (stock archive is the source of truth; copy to jr-artifacts)", Mode.SHADOW.name());
        items.add("Verify (stage 2: also read back and compare with the stock archive)", Mode.VERIFY.name());
        items.add("Primary (serve verified archives from jr-artifacts; stock copy kept)", Mode.PRIMARY.name());
        return items;
    }

    /**
     * Shown under "enabled" when the factory is not listed, besides the inherited version check.
     *
     * @param value the checkbox value
     * @return the result
     */
    @Override
    @POST
    public FormValidation doCheckEnabled(@QueryParameter boolean value) {
        FormValidation inherited = super.doCheckEnabled(value);
        if (inherited.kind != FormValidation.Kind.OK || !value || isFactoryListed()) {
            return inherited;
        }
        return FormValidation.warning("Not in use yet: add \"jr-artifacts\" under Artifact Management for Builds.");
    }

    /**
     * Form validation for the transfer deadline.
     *
     * @param value the deadline in seconds
     * @return the result
     */
    @POST
    public FormValidation doCheckTransferDeadlineSeconds(@QueryParameter String value) {
        Jenkins.get().checkPermission(Jenkins.ADMINISTER);
        try {
            int v = Integer.parseInt(Util.fixNull(value).trim());
            if (v < 1 || v > MAX_TRANSFER_DEADLINE_SECONDS) {
                return FormValidation.error("Must be between 1 and " + MAX_TRANSFER_DEADLINE_SECONDS + " seconds.");
            }
            return FormValidation.ok();
        } catch (NumberFormatException e) {
            return FormValidation.error("Must be a whole number of seconds.");
        }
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
