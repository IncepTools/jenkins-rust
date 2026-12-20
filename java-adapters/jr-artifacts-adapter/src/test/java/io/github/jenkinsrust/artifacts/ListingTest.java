package io.github.jenkinsrust.artifacts;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import jenkins.util.VirtualFile;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class ListingTest {

    @TempDir
    Path dir;

    private String reason() {
        return Listing.stockOnlyReason(VirtualFile.forFile(dir.toFile()));
    }

    private void files() throws IOException {
        Files.createDirectories(dir.resolve("a/b"));
        Files.writeString(dir.resolve("a/b/c.txt"), "c");
        Files.writeString(dir.resolve("top.txt"), "");
    }

    @Test
    void regularFilesAndDirectoriesCanBeServedFromTheCopy() throws IOException {
        files();
        assertNull(reason());
        assertNull(Listing.stockOnlyReason(VirtualFile.forFile(dir.resolve("missing").toFile())), "no archive");
    }

    @Test
    void symbolicLinksNeedTheStockArchive() throws IOException {
        files();
        Files.createSymbolicLink(dir.resolve("a/link"), Path.of("b/c.txt"));
        String r = reason();
        assertNotNull(r);
        assertTrue(r.contains("symbolic link") && r.contains("link"), r);
    }

    @Test
    void danglingAndDirectoryLinksNeedTheStockArchive() throws IOException {
        files();
        Files.createSymbolicLink(dir.resolve("dangling"), Path.of("missing.txt"));
        assertNotNull(reason());
        Files.delete(dir.resolve("dangling"));
        Files.createSymbolicLink(dir.resolve("dirlink"), Path.of("a"));
        assertNotNull(reason());
    }

    @Test
    void emptyDirectoriesNeedTheStockArchive() throws IOException {
        files();
        Files.createDirectories(dir.resolve("a/empty"));
        String r = reason();
        assertNotNull(r);
        assertTrue(r.contains("empty directory"), r);
    }

    @Test
    void tmpDirectoriesNeedTheStockArchive() throws IOException {
        files();
        Files.createDirectories(dir.resolve("ws@tmp"));
        Files.writeString(dir.resolve("ws@tmp/x"), "x");
        String r = reason();
        assertNotNull(r);
        assertTrue(r.contains("@tmp"), r);
    }
}
