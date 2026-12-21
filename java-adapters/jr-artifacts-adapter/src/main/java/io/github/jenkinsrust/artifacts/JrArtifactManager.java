package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.FilePath;
import hudson.Launcher;
import hudson.model.BuildListener;
import hudson.model.Run;
import java.io.IOException;
import java.util.Map;
import jenkins.model.ArtifactManager;
import jenkins.model.StandardArtifactManager;
import jenkins.util.VirtualFile;

/**
 * The artifact manager of a build that archived while the adapter was active. It wraps the stock
 * {@link StandardArtifactManager} of the same build, which stays the source of truth in stages 1
 * and 2 and the fallback in stage 3.
 *
 * <ul>
 *   <li>{@link #archive}: the stock manager archives first, unchanged (same transfer, same errors);
 *       then the archived files are queued for a background copy to jr-artifacts. The build never
 *       waits for jr-artifacts and never fails because of it.</li>
 *   <li>{@link #root()}: the stock archive in stages 1 and 2 (the very object the stock manager
 *       returns); in stage 3, for a build whose copy was verified, a view served from jr-artifacts
 *       with stock fallback ({@link RustVirtualFile}), unless the archive holds symbolic links,
 *       {@code @tmp} directories or empty directories ({@link Listing#stockOnlyReason}). With the
 *       adapter off, always the stock archive.</li>
 *   <li>{@link #delete()}: the stock delete, then the copy is deleted in the background.</li>
 * </ul>
 *
 * <p>Core saves this object in the build's {@code build.xml} as
 * {@code <artifactManager class="io.github.jenkinsrust.artifacts.JrArtifactManager"/>}. It has no
 * saved fields (all are transient), and its class name must never change. If the plugin is
 * removed, core cannot load the element, uses the stock manager, and the stock archive (always
 * kept) is served.
 */
public final class JrArtifactManager extends ArtifactManager {

    private transient Run<?, ?> build;
    private transient StandardArtifactManager stock;
    /** {@link #stockOnly} for a state file that does not record it. */
    private transient volatile Boolean checkedStockOnly;

    /** @param build the build */
    public JrArtifactManager(@NonNull Run<?, ?> build) {
        onLoad(build);
    }

    @Override
    public void onLoad(@NonNull Run<?, ?> build) {
        this.build = build;
        this.stock = new StandardArtifactManager(build);
        this.checkedStockOnly = null;
    }

    @Override
    public void archive(FilePath workspace, Launcher launcher, BuildListener listener, Map<String, String> artifacts)
            throws IOException, InterruptedException {
        stock.archive(workspace, launcher, listener, artifacts);
        if (JrArtifactsConfiguration.get().isActive() && !artifacts.isEmpty()) {
            ShadowCopier.get().copyAsync(build, stock.root(), artifacts.keySet());
        }
    }

    @Override
    public boolean delete() throws IOException, InterruptedException {
        boolean deleted = stock.delete();
        ShadowCopier.get().deleteAsync(build);
        return deleted;
    }

    @Override
    public VirtualFile root() {
        VirtualFile stockRoot = stock.root();
        JrArtifactsConfiguration cfg = JrArtifactsConfiguration.get();
        if (!cfg.isActive()) {
            return stockRoot;
        }
        switch (cfg.getEffectiveMode()) {
            case VERIFY:
                ShadowCopier.get().compareOnFirstAccess(build, stockRoot);
                return stockRoot;
            case PRIMARY:
                CopyState s = ShadowCopier.state(build);
                if (s != null && s.state == CopyState.State.VERIFIED && s.isFor(build)
                        && ArtifactsConnection.get().isUpForDecision() && !stockOnly(s, stockRoot)) {
                    return new RustVirtualFile(BuildKey.of(s), "", stockRoot);
                }
                return stockRoot;
            case SHADOW:
            default:
                return stockRoot;
        }
    }

    /**
     * Whether a verified build must still be served from the stock archive (see
     * {@link Listing#stockOnlyReason}). A state file written before this was recorded is checked
     * once per load of the build, with local file I/O only. The answer is kept in memory, not
     * written: a write here could recreate a state file that a concurrent delete just removed.
     */
    private boolean stockOnly(CopyState s, VirtualFile stockRoot) {
        if (s.stockOnly != null) {
            return s.stockOnly;
        }
        Boolean known = checkedStockOnly;
        if (known == null) {
            known = Listing.stockOnlyReason(stockRoot) != null;
            checkedStockOnly = known;
        }
        return known;
    }

    /** @return the build, for tests */
    Run<?, ?> build() {
        return build;
    }
}
