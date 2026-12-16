package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.io.Writer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Properties;

/**
 * A small file in the build directory recording that jr-logd holds a byte-identical copy of the
 * build's stock log. Only {@link Mode#PRIMARY} writes and reads it. Deleting it makes the build
 * read from the stock file again; the stock log itself is never changed.
 */
final class VerifiedMarker {

    static final String FILE_NAME = "jr-logd-verified.properties";

    final long length;
    final String sha256;

    private VerifiedMarker(long length, String sha256) {
        this.length = length;
        this.sha256 = sha256;
    }

    static void write(File buildDir, long length, String sha256) throws IOException {
        Properties p = new Properties();
        p.setProperty("length", Long.toString(length));
        p.setProperty("sha256", sha256);
        Path target = new File(buildDir, FILE_NAME).toPath();
        Path tmp = Files.createTempFile(buildDir.toPath(), FILE_NAME, ".tmp");
        try {
            try (Writer w = Files.newBufferedWriter(tmp, StandardCharsets.UTF_8)) {
                p.store(w, "jr-logd copy verified byte-identical to the stock log");
            }
            // Readers see no marker or a complete one, never a partial file.
            Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } finally {
            Files.deleteIfExists(tmp);
        }
    }

    @CheckForNull
    static VerifiedMarker read(File buildDir) {
        File f = new File(buildDir, FILE_NAME);
        if (!f.isFile()) {
            return null;
        }
        Properties p = new Properties();
        try (InputStream in = Files.newInputStream(f.toPath())) {
            p.load(in);
            long length = Long.parseLong(p.getProperty("length", "-1"));
            String sha = p.getProperty("sha256", "");
            return length < 0 || sha.isEmpty() ? null : new VerifiedMarker(length, sha);
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }
}
