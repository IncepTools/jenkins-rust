package io.github.jenkinsrust.fingerprints;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import hudson.Util;
import hudson.model.FreeStyleBuild;
import hudson.model.FreeStyleProject;
import hudson.model.Fingerprint;
import io.github.jenkinsrust.proto.fingerprints.v1.BuildPtr;
import io.github.jenkinsrust.proto.fingerprints.v1.JobUsage;
import io.github.jenkinsrust.proto.fingerprints.v1.Range;
import java.util.List;
import jenkins.model.Jenkins;
import org.junit.jupiter.api.Test;
import org.jvnet.hudson.test.JenkinsRule;
import org.jvnet.hudson.test.junit.jupiter.WithJenkins;

/** The record mapping: lossless for everything core persists, and read exactly as core reads stock files. */
@WithJenkins
class FingerprintRecordsTest {

    @Test
    void roundTripMatchesCoreSerialisationAndStockFile(JenkinsRule j) throws Exception {
        FreeStyleProject p = j.createFreeStyleProject("p");
        FreeStyleBuild b = j.buildAndAssertSuccess(p);
        Fingerprint fp = Jenkins.get().getFingerprintMap().getOrCreate(b, "a b&<c>.jar", Util.getDigestOf("one"));
        fp.add("folder/job & <co>", 3);
        fp.add("other", 1);
        fp.add("other", 2);
        fp.add("other", 3);
        fp.add("other", 7);
        fp.getPersistedFacets().add(new TestFacet(fp, 1234L, "<data> & \"quotes\" \r\n unicode é 中", true));
        fp.getPersistedFacets().add(new TestFacet(fp, 5678L, "second", false));

        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint rec = FingerprintRecords.encode(fp);
        assertEquals(fp.getHashString(), rec.getId());
        assertEquals("p", rec.getOriginal().getJob());
        assertEquals(b.getNumber(), rec.getOriginal().getNumber());
        assertEquals(2, rec.getFacetsCount());
        // Usages sorted by job name, ranges [start, end).
        assertEquals("folder/job & <co>", rec.getUsages(0).getJob());
        assertEquals(List.of(range(1, 4), range(7, 8)), rec.getUsages(1).getRangesList());

        Fingerprint back = FingerprintRecords.decode(rec);
        String xml = Fingerprint.getXStream().toXML(fp);
        assertEquals(xml, Fingerprint.getXStream().toXML(back));
        assertEquals(rec, FingerprintRecords.encode(back));
        TestFacet f = back.getFacet(TestFacet.class);
        assertEquals("<data> & \"quotes\" \r\n unicode é 中", f.getData());
        assertEquals(1234L, f.getTimestamp());

        // The stock storage wrote the same fingerprint to its file: core reads both identically.
        Fingerprint stock = JrFingerprintStorage.fileStorage().load(fp.getHashString());
        assertEquals(Fingerprint.getXStream().toXML(stock), Fingerprint.getXStream().toXML(back));
    }

    @Test
    void noOriginalNoUsagesNoFacets(JenkinsRule j) throws Exception {
        Fingerprint fp = Jenkins.get().getFingerprintMap().getOrCreate((hudson.model.Run<?, ?>) null, "plain.txt",
                Util.getDigestOf("two"));
        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint rec = FingerprintRecords.encode(fp);
        assertFalse(rec.hasOriginal());
        assertEquals(0, rec.getUsagesCount());
        Fingerprint back = FingerprintRecords.decode(rec);
        assertEquals(Fingerprint.getXStream().toXML(fp), Fingerprint.getXStream().toXML(back));
        assertTrue(back.getPersistedFacets().isEmpty());
    }

    @Test
    void nonCanonicalRangesComeBackAsStockWouldReadThem(JenkinsRule j) throws Exception {
        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint rec = io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint
                .newBuilder()
                .setId(Util.getDigestOf("three"))
                .setTimestampMillis(1_700_000_000_123L)
                .setFileName("x")
                .setOriginal(BuildPtr.newBuilder().setJob("j").setNumber(4))
                .addUsages(JobUsage.newBuilder().setJob("j")
                        .addRanges(range(1, 2)).addRanges(range(2, 3)).addRanges(range(10, 11)).addRanges(range(5, 9)))
                .build();
        assertEquals("1,2,10,5-8", FingerprintRecords.ranges(rec.getUsages(0).getRangesList()));
        Fingerprint back = FingerprintRecords.decode(rec);
        // RangeSet.fromString keeps order and does not merge: exactly the ranges sent.
        assertEquals("[1,2),[2,3),[10,11),[5,9)", back.getRangeSet("j").toString());
        assertEquals(1_700_000_000_123L, back.getTimestamp().getTime());
        assertEquals(rec, FingerprintRecords.encode(back));
    }

    @Test
    void rejectsRecordsCoreCannotTrust(JenkinsRule j) {
        io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint ok = io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint
                .newBuilder().setId(Util.getDigestOf("four")).setFileName("x").build();
        assertThrows(java.io.IOException.class, () -> FingerprintRecords.decode(ok.toBuilder().setId("ABC").build()));
        assertThrows(java.io.IOException.class, () -> FingerprintRecords.decode(
                ok.toBuilder().addFacets(io.github.jenkinsrust.shaded.com.google.protobuf.ByteString.copyFromUtf8("not xml")).build()));
        assertThrows(java.io.IOException.class, () -> FingerprintRecords.decode(
                ok.toBuilder().addFacets(io.github.jenkinsrust.shaded.com.google.protobuf.ByteString.copyFromUtf8("<?xml version='1.0'?><a/>")).build()));
        assertFalse(FingerprintRecords.isValidId("0123456789ABCDEF0123456789abcdef"));
        assertFalse(FingerprintRecords.isValidId("../../secrets/master.key0000000"));
        assertTrue(FingerprintRecords.isValidId(Util.getDigestOf("five")));
    }

    private static Range range(int start, int end) {
        return Range.newBuilder().setStart(start).setEnd(end).build();
    }
}
