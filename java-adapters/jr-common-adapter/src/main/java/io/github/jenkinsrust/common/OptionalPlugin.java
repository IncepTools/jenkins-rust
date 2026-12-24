package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.PluginWrapper;
import jenkins.model.Jenkins;

/**
 * Guards code that uses an optional plugin dependency.
 *
 * <p>{@code @Extension(optional = true)} does not keep a class away when the optional plugin is
 * missing: Jenkins only skips the extension if creating it fails to link, and the JVM resolves a
 * class named in a method body the first time that method runs, not when the extension is
 * created. Such an extension is then registered, and fails with {@code NoClassDefFoundError} when
 * it is called. So every class that names a type of an optional plugin is touched only after
 * {@link #isActive} returned true, as {@link OpenTelemetryTraceparentSource} does.
 */
public final class OptionalPlugin {

    private OptionalPlugin() {}

    /**
     * @param shortName the plugin's short name, for example {@code opentelemetry}
     * @return whether that plugin is installed and active
     */
    public static boolean isActive(@NonNull String shortName) {
        Jenkins j = Jenkins.getInstanceOrNull();
        PluginWrapper w = j == null ? null : j.getPluginManager().getPlugin(shortName);
        return w != null && w.isActive();
    }
}
