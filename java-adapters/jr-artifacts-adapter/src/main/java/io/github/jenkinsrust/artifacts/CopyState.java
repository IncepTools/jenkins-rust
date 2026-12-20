package io.github.jenkinsrust.artifacts;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Run;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Locale;
import java.util.Properties;

/**
 * A small file in the build directory ({@value #FILE_NAME}) recording the state of the build's
 * copy in jr-artifacts, and the build reference the copy is stored under.
 *
 * <p>The build reference is recorded when the first copy starts, so a job renamed or moved later
 * still finds its copy under the old name, for deletion. Stage 2 and 3 use the copy only in state
 * {@link State#VERIFIED}, and only while the reference is still the build's own
 * ({@link #isFor}): after a rename, a new job with the old name stores its builds under the same
 * reference and replaces the copy, so it can no longer be trusted to hold this build's bytes. Deleting the file makes the build use the stock archive only; the stock
 * archive itself is never changed by the adapter.
 *
 * <p>{@code stockOnly} is recorded with {@link State#VERIFIED}: true when stage 3 must serve the
 * stock archive although the copy is verified, because the archive holds entries a view served
 * from jr-artifacts cannot reproduce ({@link Listing#stockOnlyReason}). Files written before this
 * property existed lack it ({@code null}); stage 3 then works it out once per load of the build.
 */
final class CopyState {

    static final String FILE_NAME = "jr-artifacts.properties";

    /** Where the copy is. */
    enum State {
        /** Copies are running or the build is not finalized yet. */
        COPYING,
        /** The copy equals the stock archive (paths, sizes and SHA-256 of every file). */
        VERIFIED,
        /** The copy differs from the stock archive. */
        MISMATCH,
        /** A copy was abandoned; never compared. */
        INCOMPLETE
    }

    final String job;
    final long number;
    final State state;
    final long files;
    final long bytes;
    /** See the class comment; null when not recorded. */
    @CheckForNull
    final Boolean stockOnly;

    CopyState(@NonNull String job, long number, @NonNull State state, long files, long bytes) {
        this(job, number, state, files, bytes, null);
    }

    private CopyState(String job, long number, State state, long files, long bytes, Boolean stockOnly) {
        this.job = job;
        this.number = number;
        this.state = state;
        this.files = files;
        this.bytes = bytes;
        this.stockOnly = stockOnly;
    }

    /** @return this state with another outcome; {@code stockOnly} is not carried over */
    @NonNull
    /**
     * @param run a build
     * @return whether the copy is stored under the build's current job full name and number
     */
    boolean isFor(@NonNull Run<?, ?> run) {
        return job.equals(run.getParent().getFullName()) && number == run.getNumber();
    }

    CopyState with(@NonNull State s, long files, long bytes) {
        return new CopyState(job, number, s, files, bytes, null);
    }

    @NonNull
    CopyState withStockOnly(boolean stockOnly) {
        return new CopyState(job, number, state, files, bytes, stockOnly);
    }

    void write(@NonNull File buildDir) throws IOException {
        Properties p = new Properties();
        p.setProperty("job", job);
        p.setProperty("number", Long.toString(number));
        p.setProperty("state", state.name());
        p.setProperty("files", Long.toString(files));
        p.setProperty("bytes", Long.toString(bytes));
        if (stockOnly != null) {
            p.setProperty("stockOnly", stockOnly.toString());
        }
        Path target = new File(buildDir, FILE_NAME).toPath();
        Path tmp = Files.createTempFile(buildDir.toPath(), FILE_NAME, ".tmp");
        try {
            try (Writer w = Files.newBufferedWriter(tmp, StandardCharsets.UTF_8)) {
                p.store(w, "State of this build's copy in jr-artifacts");
            }
            // Readers see no file or a complete one, never a partial file.
            Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } finally {
            Files.deleteIfExists(tmp);
        }
    }

    @CheckForNull
    static CopyState read(@NonNull File buildDir) {
        File f = new File(buildDir, FILE_NAME);
        if (!f.isFile()) {
            return null;
        }
        Properties p = new Properties();
        try (InputStream in = Files.newInputStream(f.toPath())) {
            p.load(in);
            String job = p.getProperty("job", "");
            long number = Long.parseLong(p.getProperty("number", "-1"));
            State s = State.valueOf(p.getProperty("state", "").toUpperCase(Locale.ROOT));
            long files = Long.parseLong(p.getProperty("files", "0"));
            long bytes = Long.parseLong(p.getProperty("bytes", "0"));
            String so = p.getProperty("stockOnly");
            Boolean stockOnly = so == null ? null : Boolean.valueOf(so.trim());
            return job.isEmpty() || number < 0 ? null : new CopyState(job, number, s, files, bytes, stockOnly);
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    static void delete(@NonNull File buildDir) throws IOException {
        Files.deleteIfExists(new File(buildDir, FILE_NAME).toPath());
    }
}
