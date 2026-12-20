package io.github.jenkinsrust.fingerprints;

import com.thoughtworks.xstream.XStreamException;
import com.thoughtworks.xstream.converters.basic.DateConverter;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.Fingerprint;
import hudson.security.ACL;
import hudson.security.ACLContext;
import io.github.jenkinsrust.proto.fingerprints.v1.BuildPtr;
import io.github.jenkinsrust.proto.fingerprints.v1.JobUsage;
import io.github.jenkinsrust.proto.fingerprints.v1.Range;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Date;
import java.util.Hashtable;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.regex.Pattern;
import jenkins.model.FingerprintFacet;

/**
 * Maps a {@link Fingerprint} to the {@code jr.fingerprints.v1.Fingerprint} record and back, using
 * only public core API and core's own XStream ({@link Fingerprint#getXStream()}).
 *
 * <p><b>To a record.</b> The structured fields come from public getters; the original build is read
 * as SYSTEM because {@link Fingerprint#getOriginal()} hides it from users who can't see the job.
 * Usages are sent sorted by job name, so the same fingerprint always gives the same record (core
 * keeps them in a {@code Hashtable}, whose order is not stable). Each persisted
 * {@link FingerprintFacet} is serialised on its own with core's XStream, as opaque bytes.
 *
 * <p><b>From a record.</b> The record is turned back into the XML core writes for a fingerprint
 * ({@code FileFingerprintStorage}: {@code timestamp} with XStream's {@code DateConverter},
 * {@code original}, {@code md5sum}, {@code fileName}, {@code usages} with ranges in the compact
 * {@code 1-3,5} form, then the facets element by element) and read with core's XStream, exactly as
 * the stock storage reads its files. So a fingerprint loads from jr-fingerprints with the same
 * classes, converters, class filter and facet handling as from a stock file. Ranges go through the
 * same compact text as in stock files, so jr-fingerprints returns what the stock storage would.
 */
final class FingerprintRecords {

    private static final DateConverter DATE_CONVERTER = new DateConverter();
    private static final Pattern ID = Pattern.compile("[0-9a-f]{32}");

    private FingerprintRecords() {}

    /**
     * @param id a candidate id
     * @return whether it is a fingerprint id jr-fingerprints accepts: 32 lowercase hex characters,
     *     as {@link Fingerprint#getHashString()} produces
     */
    static boolean isValidId(String id) {
        return id != null && ID.matcher(id).matches();
    }

    /**
     * @param fp a fingerprint
     * @return its record
     * @throws IOException for a subclass of {@link Fingerprint} (its extra fields would be lost), an
     *     invalid id, or a facet XStream can't write
     */
    static @NonNull io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint encode(@NonNull Fingerprint fp) throws IOException {
        if (fp.getClass() != Fingerprint.class) {
            throw new IOException("jr-fingerprints stores hudson.model.Fingerprint only, not " + fp.getClass().getName());
        }
        // The same monitor as Fingerprint's own synchronized methods (add, trim, rename, save).
        synchronized (fp) {
            String id = fp.getHashString();
            if (!isValidId(id)) {
                throw new IOException("not a fingerprint id: " + id);
            }
            io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint.Builder b =
                    io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint.newBuilder()
                            .setId(id)
                            .setTimestampMillis(fp.getTimestamp().getTime())
                            .setFileName(nonNull(fp.getFileName()));
            Fingerprint.BuildPtr original;
            try (ACLContext ignored = ACL.as2(ACL.SYSTEM2)) {
                original = fp.getOriginal();
            }
            if (original != null) {
                b.setOriginal(BuildPtr.newBuilder().setJob(nonNull(original.getName())).setNumber(original.getNumber()));
            }
            Hashtable<String, Fingerprint.RangeSet> usages = fp.getUsages();
            if (usages != null) {
                for (Map.Entry<String, Fingerprint.RangeSet> e : new TreeMap<>(usages).entrySet()) {
                    JobUsage.Builder u = JobUsage.newBuilder().setJob(e.getKey());
                    if (e.getValue() != null) {
                        for (Fingerprint.Range r : e.getValue().getRanges()) {
                            u.addRanges(Range.newBuilder().setStart(r.getStart()).setEnd(r.getEnd()));
                        }
                    }
                    b.addUsages(u);
                }
            }
            try {
                for (FingerprintFacet f : fp.getPersistedFacets()) {
                    b.addFacets(io.github.jenkinsrust.shaded.com.google.protobuf.ByteString.copyFrom(
                            Fingerprint.getXStream().toXML(f), StandardCharsets.UTF_8));
                }
            } catch (XStreamException e) {
                throw new IOException("can't serialise a facet of fingerprint " + id, e);
            }
            return b.build();
        }
    }

    /**
     * @param r a record returned by jr-fingerprints
     * @return the fingerprint, read by core's XStream
     * @throws IOException if the record is not a valid fingerprint
     */
    static @NonNull Fingerprint decode(@NonNull io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r) throws IOException {
        Object loaded;
        try {
            loaded = Fingerprint.getXStream().fromXML(toXml(r));
        } catch (XStreamException | IllegalArgumentException e) {
            throw new IOException("jr-fingerprints returned a record for " + r.getId() + " that core can't read", e);
        }
        if (!(loaded instanceof Fingerprint fp) || loaded.getClass() != Fingerprint.class) {
            throw new IOException("jr-fingerprints returned a record for " + r.getId() + " that is not a fingerprint");
        }
        if (!fp.getHashString().equals(r.getId())) {
            throw new IOException("jr-fingerprints returned fingerprint " + fp.getHashString() + " for " + r.getId());
        }
        return fp;
    }

    /**
     * @param r a record
     * @return the fingerprint XML core would read for it
     * @throws IOException if the id or a facet is not usable
     */
    static @NonNull String toXml(@NonNull io.github.jenkinsrust.proto.fingerprints.v1.Fingerprint r) throws IOException {
        if (!isValidId(r.getId())) {
            throw new IOException("jr-fingerprints returned an invalid id: " + r.getId());
        }
        StringBuilder x = new StringBuilder(256);
        x.append("<fingerprint>\n  <timestamp>")
                .append(DATE_CONVERTER.toString(new Date(r.getTimestampMillis())))
                .append("</timestamp>\n");
        if (r.hasOriginal()) {
            x.append("  <original>\n    <name>").append(escape(r.getOriginal().getJob()))
                    .append("</name>\n    <number>").append(r.getOriginal().getNumber())
                    .append("</number>\n  </original>\n");
        }
        x.append("  <md5sum>").append(r.getId()).append("</md5sum>\n");
        x.append("  <fileName>").append(escape(r.getFileName())).append("</fileName>\n");
        x.append("  <usages>\n");
        for (JobUsage u : r.getUsagesList()) {
            x.append("    <entry>\n      <string>").append(escape(u.getJob()))
                    .append("</string>\n      <ranges>").append(ranges(u.getRangesList()))
                    .append("</ranges>\n    </entry>\n");
        }
        x.append("  </usages>\n");
        if (r.getFacetsCount() == 0) {
            x.append("  <facets/>\n");
        } else {
            x.append("  <facets>\n");
            for (io.github.jenkinsrust.shaded.com.google.protobuf.ByteString f : r.getFacetsList()) {
                String facet = f.toStringUtf8();
                if (!facet.trim().startsWith("<") || facet.contains("<?xml")) {
                    throw new IOException("jr-fingerprints returned a facet of " + r.getId() + " that is not an XML element");
                }
                x.append(facet).append('\n');
            }
            x.append("  </facets>\n");
        }
        x.append("</fingerprint>");
        return x.toString();
    }

    /**
     * The compact form of {@code Fingerprint.RangeSet.ConverterImpl.serialize}: {@code 1-3,5} for
     * builds 1, 2, 3, 5 ({@code M-N} is inclusive, {@link Range} is {@code [start, end)}).
     */
    static @NonNull String ranges(@NonNull List<Range> ranges) {
        StringBuilder buf = new StringBuilder(ranges.size() * 10);
        for (Range r : ranges) {
            if (!buf.isEmpty()) {
                buf.append(',');
            }
            if (r.getEnd() - r.getStart() == 1) {
                buf.append(r.getStart());
            } else {
                buf.append(r.getStart()).append('-').append(r.getEnd() - 1);
            }
        }
        return buf.toString();
    }

    /** Text content escaping; {@code \r} is kept as a character reference so XML parsing keeps it. */
    private static String escape(String s) {
        StringBuilder b = new StringBuilder(s.length() + 16);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '<' -> b.append("&lt;");
                case '>' -> b.append("&gt;");
                case '&' -> b.append("&amp;");
                case '\r' -> b.append("&#xd;");
                default -> b.append(c);
            }
        }
        return b.toString();
    }

    private static String nonNull(String s) {
        return s == null ? "" : s;
    }
}
