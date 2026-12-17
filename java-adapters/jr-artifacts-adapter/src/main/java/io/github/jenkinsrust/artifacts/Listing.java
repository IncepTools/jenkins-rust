package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.artifacts.v1.Entry;
import io.github.jenkinsrust.proto.artifacts.v1.EntryKind;
import io.github.jenkinsrust.proto.artifacts.v1.ListRequest;
import io.github.jenkinsrust.proto.artifacts.v1.ListResponse;
import java.io.IOException;
import java.io.InputStream;
import java.util.HexFormat;
import java.util.Iterator;
import java.util.Map;
import java.util.SortedMap;
import java.util.TreeMap;
import jenkins.util.VirtualFile;

/**
 * Every file of one archive, by relative {@code /}-separated path, with its size and SHA-256: of
 * the stock archive (hashed by streaming each file) or of the copy in jr-artifacts (from a
 * recursive List, which carries the SHA-256 the service computed when it stored the file).
 */
final class Listing {

    /** Hard bound on listed files, above jr-artifacts' default per-build limit of 100 000. */
    static final int MAX_FILES = 1_000_000;

    private Listing() {}

    /** Walks the stock archive and hashes every file. */
    static @NonNull SortedMap<String, FileDigest> stock(@NonNull VirtualFile root) throws IOException {
        SortedMap<String, FileDigest> out = new TreeMap<>();
        walk(root, "", out);
        return out;
    }

    private static void walk(VirtualFile dir, String prefix, SortedMap<String, FileDigest> out) throws IOException {
        for (VirtualFile child : dir.list()) {
            String path = prefix + child.getName();
            if (child.isFile()) {
                if (out.size() >= MAX_FILES) {
                    throw new IOException("more than " + MAX_FILES + " files in the stock archive");
                }
                try (InputStream in = child.open()) {
                    out.put(path, FileDigest.of(in));
                }
            } else if (child.isDirectory()) {
                walk(child, path + "/", out);
            }
        }
    }

    /**
     * Every file of the copy, from a recursive List, page by page.
     *
     * @return the files, or null if jr-artifacts has no committed archive for the build
     */
    @CheckForNull
    static SortedMap<String, FileDigest> rust(@NonNull ArtifactsConnection conn, @NonNull BuildKey key,
            @CheckForNull String traceparent) {
        SortedMap<String, FileDigest> out = new TreeMap<>();
        String token = "";
        boolean archived = false;
        do {
            ListResponse page = conn.blocking(traceparent).list(ListRequest.newBuilder()
                    .setBuild(key.toProto()).setRecursive(true).setPageToken(token).build());
            archived |= page.getArchived();
            for (Entry e : page.getEntriesList()) {
                if (e.getKind() == EntryKind.ENTRY_KIND_FILE) {
                    out.put(e.getName(), new FileDigest(e.getSize(), HexFormat.of().formatHex(e.getSha256().toByteArray())));
                }
            }
            if (out.size() > MAX_FILES) {
                throw new IllegalStateException("more than " + MAX_FILES + " files listed by jr-artifacts");
            }
            token = page.getNextPageToken();
        } while (!token.isEmpty());
        return archived ? out : null;
    }

    /**
     * @return null if both hold the same paths with the same sizes and SHA-256, otherwise the
     *     first difference, without file contents
     */
    @CheckForNull
    static String difference(@NonNull SortedMap<String, FileDigest> stock, @NonNull SortedMap<String, FileDigest> copy) {
        Iterator<Map.Entry<String, FileDigest>> a = stock.entrySet().iterator();
        Iterator<Map.Entry<String, FileDigest>> b = copy.entrySet().iterator();
        while (a.hasNext() || b.hasNext()) {
            Map.Entry<String, FileDigest> x = a.hasNext() ? a.next() : null;
            Map.Entry<String, FileDigest> y = b.hasNext() ? b.next() : null;
            if (x == null) {
                return "extra file in the copy: " + y.getKey();
            }
            if (y == null) {
                return "missing in the copy: " + x.getKey();
            }
            int c = x.getKey().compareTo(y.getKey());
            if (c < 0) {
                return "missing in the copy: " + x.getKey();
            }
            if (c > 0) {
                return "extra file in the copy: " + y.getKey();
            }
            if (x.getValue().size() != y.getValue().size()) {
                return x.getKey() + ": " + x.getValue().size() + " bytes in the stock archive, "
                        + y.getValue().size() + " in the copy";
            }
            if (!x.getValue().sha256().equals(y.getValue().sha256())) {
                return x.getKey() + ": SHA-256 differs";
            }
        }
        return null;
    }
}
