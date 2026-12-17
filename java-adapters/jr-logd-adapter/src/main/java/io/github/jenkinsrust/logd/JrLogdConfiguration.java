package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.Extension;
import hudson.ExtensionList;
import hudson.Util;
import hudson.util.FormValidation;
import hudson.util.ListBoxModel;
import io.github.jenkinsrust.common.AbstractServiceConfiguration;
import io.github.jenkinsrust.common.MigrationLadder;
import io.github.jenkinsrust.common.ServiceConnection;
import jenkins.model.Jenkins;
import org.jenkinsci.Symbol;
import org.kohsuke.stapler.DataBoundSetter;
import org.kohsuke.stapler.QueryParameter;
import org.kohsuke.stapler.verb.POST;

/**
 * Global settings for the jr-logd adapter, in <b>Manage Jenkins → System</b> and in
 * Configuration as Code under {@code unclassified: jrLogd:}.
 *
 * <p>The connection settings ({@code enabled}, {@code address}, {@code deadlineSeconds} and the
 * TLS settings) and their form checks are inherited from {@link AbstractServiceConfiguration}
 * (jr-common-adapter); they keep their JCasC keys and saved XML element names. This class name is
 * the saved file's name and root element ({@code io.github.jenkinsrust.logd.JrLogdConfiguration.xml}),
 * so it must never change.
 *
 * <p>The adapter is <b>off by default</b>. While it is off, or while jr-logd is unreachable,
 * Pipeline builds use the stock file log storage, unchanged.
 */
@Extension
@Symbol("jrLogd")
public class JrLogdConfiguration extends AbstractServiceConfiguration {

    private Mode mode = Mode.SHADOW;
    private boolean autoRollback = true;
    private double mismatchThresholdPercent = 0.0;
    private double incompleteThresholdPercent = 1.0;
    private int minBuildsForRates = 20;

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

    @Override
    protected @NonNull ServiceConnection connection() {
        return LogdConnection.get();
    }

    @Override
    protected @NonNull String serviceName() {
        return LogdConnection.SERVICE;
    }

    @Override
    protected @NonNull String fallbackDescription() {
        return "stock log storage";
    }

    @Override
    protected @NonNull String protectedDataDescription() {
        return "log data";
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

    /** @return the rollback guard, for the configuration page */
    public MigrationGuard getGuard() {
        return MigrationGuard.get();
    }

    /** @return the counters of the shadow comparison, for the configuration page */
    public ShadowStats getStats() {
        return ShadowStats.get();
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
