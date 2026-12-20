package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.artifacts.v1.Entry;
import io.github.jenkinsrust.proto.artifacts.v1.EntryKind;
import io.github.jenkinsrust.proto.artifacts.v1.ListRequest;
import io.github.jenkinsrust.proto.artifacts.v1.ListResponse;
import io.github.jenkinsrust.proto.artifacts.v1.StatRequest;
import io.github.jenkinsrust.proto.artifacts.v1.StatResponse;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import java.io.IOException;
import java.io.InputStream;
import java.io.Serializable;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.util.VirtualFile;

/**
 * Stage 3 view of a verified build's archive: names, kinds, sizes, listings and bytes come from
 * jr-artifacts; anything jr-artifacts cannot answer comes from the stock archive at the same path,
 * which every stage keeps.
 *
 * <ul>
 *   <li>Identity ({@link #getName()}, {@link #toURI()}, so {@code equals}) is the stock file's, so
 *       URLs and comparisons are unchanged.</li>
 *   <li>Timestamps, file modes and symbolic links come from the stock archive: the v1 contract does
 *       not carry them.</li>
 *   <li>A path jr-artifacts does not know (for example a file another plugin wrote into the stock
 *       archive directory directly) is looked up in the stock archive.</li>
 *   <li>Any error falls back to the stock archive for that operation, counted in
 *       {@link ArtifactsStats#getReadFallbacks()}.</li>
 * </ul>
 *
 * <p>Only public, unrestricted {@link VirtualFile} methods are overridden; the others keep core's
 * defaults, which are built on these. {@link #toExternalURL()} stays {@code null}: presigned URLs
 * are an open decision. Never serialized in practice (core runs callables locally for this class).
 */
final class RustVirtualFile extends VirtualFile {

    private static final long serialVersionUID = 1L;
    private static final Logger LOGGER = Logger.getLogger(RustVirtualFile.class.getName());

    private final BuildKey key;
    /** Path relative to the archive root, {@code /}-separated; "" is the root. */
    private final String path;
    /** The stock file at the same path. */
    private final VirtualFile stock;

    /** What jr-artifacts said about this path, once asked (or listed by the parent). */
    private record Known(EntryKind kind, long size) implements Serializable {
        private static final long serialVersionUID = 1L;
    }

    private volatile Known known;

    RustVirtualFile(@NonNull BuildKey key, @NonNull String path, @NonNull VirtualFile stock) {
        this.key = key;
        this.path = path;
        this.stock = stock;
    }

    private RustVirtualFile(BuildKey key, String path, VirtualFile stock, EntryKind kind, long size) {
        this(key, path, stock);
        this.known = new Known(kind, size);
    }

    private static ArtifactsConnection conn() {
        return ArtifactsConnection.get();
    }

    /** @return the kind in jr-artifacts, or null if it could not be asked (use the stock archive) */
    @CheckForNull
    private EntryKind kind() {
        Known k = known;
        if (k == null) {
            try {
                StatResponse r = conn().blocking(null).stat(StatRequest.newBuilder()
                        .setBuild(key.toProto()).setPath(path).build());
                if (!r.getArchived()) {
                    return fellBack("Stat", null);
                }
                k = new Known(r.getKind(), r.getSize());
                known = k;
            } catch (StatusRuntimeException e) {
                return fellBack("Stat", e);
            }
        }
        return k.kind();
    }

    private EntryKind fellBack(String call, @CheckForNull Exception e) {
        ArtifactsStats.get().readFallbacks.incrementAndGet();
        LOGGER.log(Level.FINE, "jr-artifacts " + call + " of " + path + " in " + key + " failed; using the stock archive", e);
        return null;
    }

    private static boolean known(@CheckForNull EntryKind k) {
        return k == EntryKind.ENTRY_KIND_FILE || k == EntryKind.ENTRY_KIND_DIRECTORY;
    }

    @NonNull
    @Override
    public String getName() {
        return stock.getName();
    }

    @NonNull
    @Override
    public URI toURI() {
        return stock.toURI();
    }

    @Override
    public VirtualFile getParent() {
        VirtualFile parent = stock.getParent();
        if (path.isEmpty() || parent == null) {
            return parent;
        }
        int slash = path.lastIndexOf('/');
        return new RustVirtualFile(key, slash < 0 ? "" : path.substring(0, slash), parent);
    }

    @Override
    public boolean isDirectory() throws IOException {
        EntryKind k = kind();
        return known(k) ? k == EntryKind.ENTRY_KIND_DIRECTORY : stock.isDirectory();
    }

    @Override
    public boolean isFile() throws IOException {
        EntryKind k = kind();
        return known(k) ? k == EntryKind.ENTRY_KIND_FILE : stock.isFile();
    }

    @Override
    public boolean exists() throws IOException {
        return known(kind()) || stock.exists();
    }

    @CheckForNull
    @Override
    public String readLink() throws IOException {
        return stock.readLink();
    }

    @NonNull
    @Override
    public VirtualFile[] list() throws IOException {
        if (kind() != EntryKind.ENTRY_KIND_DIRECTORY) {
            return stock.list();
        }
        List<VirtualFile> out = new ArrayList<>();
        String token = "";
        try {
            do {
                ListResponse page = conn().blocking(null).list(ListRequest.newBuilder()
                        .setBuild(key.toProto()).setDir(path).setPageToken(token).build());
                if (!page.getArchived()) {
                    fellBack("List", null);
                    return stock.list();
                }
                for (Entry e : page.getEntriesList()) {
                    out.add(new RustVirtualFile(key, join(e.getName()), stock.child(e.getName()), e.getKind(), e.getSize()));
                }
                if (out.size() > Listing.MAX_FILES) {
                    throw new IOException("more than " + Listing.MAX_FILES + " entries in " + path);
                }
                token = page.getNextPageToken();
            } while (!token.isEmpty());
        } catch (StatusRuntimeException e) {
            fellBack("List", e);
            return stock.list();
        }
        return out.toArray(new VirtualFile[0]);
    }

    private String join(String name) {
        return path.isEmpty() ? name : path + "/" + name;
    }

    @NonNull
    @Override
    public VirtualFile child(@NonNull String name) {
        return new RustVirtualFile(key, join(name), stock.child(name));
    }

    @Override
    public long length() throws IOException {
        return kind() == EntryKind.ENTRY_KIND_FILE ? known.size() : stock.length();
    }

    @Override
    public long lastModified() throws IOException {
        return stock.lastModified();
    }

    @Override
    public int mode() throws IOException {
        return stock.mode();
    }

    @Override
    public boolean canRead() throws IOException {
        return known(kind()) || stock.canRead();
    }

    @Override
    public InputStream open() throws IOException {
        if (kind() != EntryKind.ENTRY_KIND_FILE) {
            return stock.open();
        }
        ArtifactsStats.get().primaryReads.incrementAndGet();
        return new RangedReadInputStream(conn(), key, path, known.size(), stock::open);
    }
}
