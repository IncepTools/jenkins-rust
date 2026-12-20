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
import hudson.Util;
import hudson.util.DirScanner;
import hudson.util.FileVisitor;
import hudson.util.IOUtils;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.Serializable;
import java.net.URI;
import java.nio.charset.Charset;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.OpenOption;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.logging.Level;
import java.util.logging.Logger;
import jenkins.util.VirtualFile;
import org.apache.tools.zip.Zip64Mode;
import org.apache.tools.zip.ZipEntry;
import org.apache.tools.zip.ZipOutputStream;

/**
 * Stage 3 view of a verified build's archive: names, kinds, sizes, listings and bytes come from
 * jr-artifacts; anything jr-artifacts cannot answer comes from the stock archive at the same path,
 * which every stage keeps.
 *
 * <ul>
 *   <li>Identity ({@link #getName()}, {@link #toURI()}, so {@code equals}) is the stock file's, so
 *       URLs and comparisons are unchanged.</li>
 *   <li>Timestamps and file modes come from the stock archive: the v1 contract does not carry
 *       them.</li>
 *   <li>A path jr-artifacts does not know (for example a file another plugin wrote into the stock
 *       archive directory directly) is looked up in the stock archive.</li>
 *   <li>Any error falls back to the stock archive for that operation, counted in
 *       {@link ArtifactsStats#getReadFallbacks()}.</li>
 *   <li>{@link #zip} writes the same bytes as the stock archive's {@code zip}: the entries, their
 *       order, modes and times come from scanning the stock archive exactly as core does, and
 *       each file's bytes from jr-artifacts.</li>
 * </ul>
 *
 * <p>Only public, unrestricted {@link VirtualFile} methods are overridden; the others keep core's
 * defaults, which are built on these. Core's symbolic-link and {@code @tmp} handling is in
 * restricted methods this class cannot override, so this view is used only for archives without
 * links, {@code @tmp} directories or empty directories ({@link Listing#stockOnlyReason}). {@link #toExternalURL()} stays {@code null}: presigned URLs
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

    /**
     * Writes the same zip as the stock archive's {@code zip} (core {@code VirtualFile.forFile}),
     * byte for byte: the same {@link DirScanner.Glob} over the stock directory decides the entries
     * and their order, and each entry is written as core's {@code ZipArchiver} writes it (Unix
     * mode, time and size of the stock file, directory bit, encoding, Zip64 as needed). Only the
     * file bytes come from jr-artifacts. The open options are not needed: this view is used only
     * for archives without symbolic links or {@code @tmp} directories, where they change nothing.
     *
     * <p>If jr-artifacts cannot list the directory, the stock archive writes the whole zip; if a
     * read fails mid-file, that file continues from the stock archive at the same offset.
     */
    @Override
    public int zip(OutputStream outputStream, String includes, String excludes, boolean useDefaultExcludes,
            String prefix, OpenOption... openOptions) throws IOException {
        Path dir = Listing.localPath(stock);
        Map<String, Long> sizes = dir == null || kind() != EntryKind.ENTRY_KIND_DIRECTORY ? null : sizesBelow();
        if (sizes == null) {
            return stock.zip(outputStream, includes, excludes, useDefaultExcludes, prefix, openOptions);
        }
        String entryPrefix = prefix == null || prefix.isBlank() ? "" : Util.ensureEndsWith(prefix, "/");
        ZipWriter writer = new ZipWriter(outputStream, entryPrefix, dir, sizes);
        try (writer) {
            new DirScanner.Glob(includes, excludes, useDefaultExcludes).scan(dir.toFile(), writer);
        }
        return writer.entries;
    }

    /**
     * Sizes of every file below this directory, from one recursive List.
     *
     * @return paths relative to the archive root, or null if jr-artifacts could not answer
     */
    @CheckForNull
    private Map<String, Long> sizesBelow() {
        Map<String, Long> out = new HashMap<>();
        String token = "";
        try {
            do {
                ListResponse page = conn().blocking(null).list(ListRequest.newBuilder()
                        .setBuild(key.toProto()).setDir(path).setRecursive(true).setPageToken(token).build());
                if (!page.getArchived()) {
                    fellBack("List", null);
                    return null;
                }
                for (Entry e : page.getEntriesList()) {
                    if (e.getKind() == EntryKind.ENTRY_KIND_FILE) {
                        out.put(e.getName(), e.getSize());
                    }
                }
                if (out.size() > Listing.MAX_FILES) {
                    fellBack("List", null);
                    return null;
                }
                token = page.getNextPageToken();
            } while (!token.isEmpty());
        } catch (StatusRuntimeException e) {
            fellBack("List", e);
            return null;
        }
        return out;
    }

    /** Core's {@code ZipArchiver.visit}, with each file's bytes read from jr-artifacts. */
    private final class ZipWriter extends FileVisitor implements AutoCloseable {
        private final byte[] buf = new byte[8192];
        private final ZipOutputStream zip;
        private final String prefix;
        private final Path dir;
        private final Map<String, Long> sizes;
        int entries;

        ZipWriter(OutputStream out, String prefix, Path dir, Map<String, Long> sizes) {
            this.prefix = prefix;
            this.dir = dir;
            this.sizes = sizes;
            zip = new ZipOutputStream(out);
            zip.setEncoding(Charset.defaultCharset().name());
            zip.setUseZip64(Zip64Mode.AsNeeded);
        }

        @Override
        public void visit(File f, String relative) throws IOException {
            int mode = IOUtils.mode(f);
            String relativePath = relative.replace('\\', '/');
            BasicFileAttributes attrs;
            try {
                attrs = Files.readAttributes(f.toPath(), BasicFileAttributes.class);
            } catch (InvalidPathException e) {
                throw new IOException(e); // as core's Util.fileToPath
            }
            if (attrs.isDirectory()) {
                ZipEntry e = new ZipEntry(prefix + relativePath + '/');
                e.setExternalAttributes(BITMASK_IS_DIRECTORY);
                if (mode != -1) {
                    e.setUnixMode(mode);
                }
                e.setTime(attrs.lastModifiedTime().toMillis());
                zip.putNextEntry(e);
                zip.closeEntry();
            } else {
                ZipEntry e = new ZipEntry(prefix + relativePath);
                if (mode != -1) {
                    e.setUnixMode(mode);
                }
                e.setTime(attrs.lastModifiedTime().toMillis());
                e.setSize(attrs.size());
                try (InputStream in = open(f)) {
                    zip.putNextEntry(e);
                    try {
                        int len;
                        while ((len = in.read(buf)) >= 0) {
                            zip.write(buf, 0, len);
                        }
                    } finally {
                        zip.closeEntry();
                    }
                }
            }
            entries++;
        }

        /** The file's bytes from jr-artifacts, or from the stock file if jr-artifacts does not hold it. */
        private InputStream open(File f) throws IOException {
            String rel = dir.relativize(f.toPath()).toString().replace(File.separatorChar, '/');
            String archivePath = path.isEmpty() ? rel : path + "/" + rel;
            Long size = sizes.get(archivePath);
            if (size == null) {
                fellBack("List", null);
                return Files.newInputStream(f.toPath());
            }
            ArtifactsStats.get().primaryReads.incrementAndGet();
            return new RangedReadInputStream(conn(), key, archivePath, size, () -> Files.newInputStream(f.toPath()));
        }

        @Override
        public void close() throws IOException {
            zip.close();
        }
    }

    /** Core's {@code ZipArchiver.BITMASK_IS_DIRECTORY}: the MS-DOS directory attribute. */
    private static final long BITMASK_IS_DIRECTORY = 1 << 4;
}
