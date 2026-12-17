package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.NonNull;
import java.io.IOException;
import java.io.InputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;

/**
 * Size and SHA-256 of one file, computed by streaming: a file is never held in memory.
 *
 * @param size bytes
 * @param sha256 lower-case hex SHA-256
 */
record FileDigest(long size, @NonNull String sha256) {

    static final int BUFFER = 64 * 1024;

    static @NonNull MessageDigest newSha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("every Java runtime has SHA-256", e);
        }
    }

    /** Reads the stream to its end; does not close it. */
    static @NonNull FileDigest of(@NonNull InputStream in) throws IOException {
        MessageDigest md = newSha256();
        byte[] buf = new byte[BUFFER];
        long size = 0;
        int n;
        while ((n = in.read(buf)) > 0) {
            md.update(buf, 0, n);
            size += n;
        }
        return new FileDigest(size, HexFormat.of().formatHex(md.digest()));
    }
}
