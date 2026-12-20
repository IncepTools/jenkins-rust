package io.github.jenkinsrust.common;

import com.cloudbees.plugins.credentials.CredentialsMatchers;
import com.cloudbees.plugins.credentials.CredentialsProvider;
import com.cloudbees.plugins.credentials.common.StandardCertificateCredentials;
import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.security.ACL;
import io.github.jenkinsrust.shaded.io.grpc.ChannelCredentials;
import io.github.jenkinsrust.shaded.io.grpc.Grpc;
import io.github.jenkinsrust.shaded.io.grpc.ManagedChannel;
import io.github.jenkinsrust.shaded.io.grpc.InsecureChannelCredentials;
import io.github.jenkinsrust.shaded.io.grpc.Status;
import io.github.jenkinsrust.shaded.io.grpc.StatusRuntimeException;
import io.github.jenkinsrust.shaded.io.grpc.TlsChannelCredentials;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.UnknownHostException;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.security.KeyStoreException;
import java.security.MessageDigest;
import java.security.cert.Certificate;
import java.security.cert.CertificateException;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.Collection;
import java.util.Collections;
import java.util.Enumeration;
import java.util.HexFormat;
import java.util.Locale;
import java.util.regex.Pattern;
import javax.net.ssl.KeyManagerFactory;
import javax.net.ssl.SSLException;
import jenkins.model.Jenkins;

/**
 * Turns an adapter's TLS settings into gRPC channel credentials, mirroring the {@code [tls]} table
 * that every Jenkins Rust service shares (for example {@code crates/jr-logd/src/tls.rs}):
 *
 * <ul>
 *   <li>TLS off: plaintext, allowed only to a loopback address unless "allow plaintext" is set
 *       (the service's {@code allow_plaintext});
 *   <li>TLS on: the server certificate is checked against the configured CA (or the JVM's default
 *       trust store when no CA is given), and its name against the address;
 *   <li>TLS on with a certificate credential: the adapter also presents a client certificate
 *       (mutual TLS, the service's {@code client_ca_file}).
 * </ul>
 *
 * <p>The client key lives in a Jenkins certificate credential, never in an adapter's settings.
 * Nothing here logs key material or the key store password.
 */
public final class GrpcChannels {

    private GrpcChannels() {}

    /**
     * Builds a channel. Does no network I/O: grpc-java connects on the first call.
     *
     * @param t the target and its credentials
     * @param maxInboundMessageBytes largest response message accepted
     * @return the channel
     */
    public static @NonNull ManagedChannel newChannel(@NonNull ChannelTarget t, int maxInboundMessageBytes) {
        return Grpc.newChannelBuilder(t.address(), t.credentials())
                .maxInboundMessageSize(maxInboundMessageBytes)
                .build();
    }

    /**
     * Channel credentials and a fingerprint of the material they were built from, so a rotated
     * client certificate (same credential ID, new content) is noticed at the next probe.
     */
    public record Material(@NonNull ChannelCredentials credentials, @NonNull String fingerprint) {}

    /**
     * Builds the channel credentials. Does no network I/O; may read the credential store.
     *
     * @throws StatusRuntimeException {@code FAILED_PRECONDITION} with a readable description
     *     when the settings can't be used (callers already handle that type)
     */
    public static @NonNull Material resolve(@NonNull ChannelSettings s) {
        if (!s.tls()) {
            if (!s.allowPlaintext() && !isLoopback(s.address())) {
                throw problem("plaintext to " + s.address() + " is refused because it is not a loopback "
                        + "address. Turn on TLS, or tick \"Allow plaintext\" to accept the risk");
            }
            return new Material(InsecureChannelCredentials.create(), "plaintext");
        }
        try {
            MessageDigest fp = MessageDigest.getInstance("SHA-256");
            TlsChannelCredentials.Builder b = TlsChannelCredentials.newBuilder();
            if (!s.caPem().isBlank()) {
                parseCertificates(s.caPem()); // clear error for a bad PEM before grpc sees it
                byte[] ca = s.caPem().getBytes(StandardCharsets.US_ASCII);
                b.trustManager(new ByteArrayInputStream(ca));
                fp.update(ca);
            }
            if (!s.credentialsId().isEmpty()) {
                StandardCertificateCredentials c = lookup(s.credentialsId());
                if (c == null) {
                    throw problem("certificate credential '" + s.credentialsId() + "' not found");
                }
                KeyStore ks = c.getKeyStore();
                char[] password = c.getPassword().getPlainText().toCharArray();
                if (!hasKeyEntry(ks)) {
                    throw problem("certificate credential '" + s.credentialsId()
                            + "' holds no private key with a certificate");
                }
                KeyManagerFactory kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());
                kmf.init(ks, password);
                b.keyManager(kmf.getKeyManagers());
                // Fingerprint the public certificates only, never the key.
                for (Enumeration<String> e = ks.aliases(); e.hasMoreElements();) {
                    Certificate[] chain = ks.getCertificateChain(e.nextElement());
                    if (chain != null) {
                        for (Certificate cert : chain) {
                            fp.update(cert.getEncoded());
                        }
                    }
                }
            }
            return new Material(b.build(), HexFormat.of().formatHex(fp.digest()));
        } catch (GeneralSecurityException | IOException e) {
            // The message of these exceptions names the problem, not key bytes.
            throw problem("TLS settings can't be used: " + e.getMessage());
        }
    }

    /** @return the certificate credential with this ID visible to the system, or null */
    @CheckForNull
    public static StandardCertificateCredentials lookup(@NonNull String id) {
        return CredentialsMatchers.firstOrNull(
                CredentialsProvider.lookupCredentialsInItemGroup(StandardCertificateCredentials.class,
                        Jenkins.get(), ACL.SYSTEM2, Collections.emptyList()),
                CredentialsMatchers.withId(id));
    }

    private static boolean hasKeyEntry(KeyStore ks) throws KeyStoreException {
        for (Enumeration<String> e = ks.aliases(); e.hasMoreElements();) {
            if (ks.isKeyEntry(e.nextElement())) {
                return true;
            }
        }
        return false;
    }

    /**
     * Parses PEM certificates.
     *
     * @return the certificates; never empty
     * @throws CertificateException if the text holds no valid certificate
     */
    public static @NonNull Collection<? extends Certificate> parseCertificates(@NonNull String pem) throws CertificateException {
        Collection<? extends Certificate> certs = CertificateFactory.getInstance("X.509")
                .generateCertificates(new ByteArrayInputStream(pem.trim().getBytes(StandardCharsets.US_ASCII)));
        if (certs.isEmpty()) {
            throw new CertificateException("no certificate found");
        }
        for (Certificate c : certs) {
            if (!(c instanceof X509Certificate)) {
                throw new CertificateException("not an X.509 certificate");
            }
        }
        return certs;
    }

    private static StatusRuntimeException problem(String description) {
        return Status.FAILED_PRECONDITION.withDescription(CONFIG_PROBLEM + description).asRuntimeException();
    }

    /** Prefix of the description of errors raised here, before any network I/O. */
    public static final String CONFIG_PROBLEM = "adapter TLS configuration: ";

    private static final Pattern IPV4 = Pattern.compile("\\d{1,3}(\\.\\d{1,3}){3}");

    /**
     * Whether {@code address} names a loopback host. Literal IPs and {@code localhost} only: no
     * DNS lookup, so a name can't be made to look local.
     *
     * @param address {@code host:port}, {@code [v6]:port}, or a gRPC target such as
     *     {@code dns:///host:port}
     * @return true for 127.0.0.0/8, ::1 and localhost
     */
    public static boolean isLoopback(@NonNull String address) {
        String a = address.trim();
        int scheme = a.indexOf("://");
        if (scheme >= 0) {
            a = a.substring(scheme + 3);
            int slash = a.indexOf('/');
            a = slash >= 0 ? a.substring(slash + 1) : a; // drop the authority of dns://authority/host
        }
        String host;
        if (a.startsWith("[")) {
            int end = a.indexOf(']');
            if (end < 0) {
                return false;
            }
            host = a.substring(1, end);
        } else {
            int colon = a.lastIndexOf(':');
            host = colon >= 0 && a.indexOf(':') == colon ? a.substring(0, colon) : a;
        }
        if (host.toLowerCase(Locale.ROOT).equals("localhost")) {
            return true;
        }
        if (!IPV4.matcher(host).matches() && !host.contains(":")) {
            return false; // a name: never resolved here
        }
        try {
            // A literal address: getByName does not query DNS for it.
            return InetAddress.getByName(host).isLoopbackAddress();
        } catch (UnknownHostException | SecurityException e) {
            return false;
        }
    }

    /**
     * Describes a failed call for the UI and the log, naming TLS problems as such.
     *
     * @param e the failure
     * @param tls whether the channel uses TLS
     * @param service the service's name in messages, for example {@code jr-logd}
     * @return a one-line description
     */
    public static @NonNull String describe(@NonNull StatusRuntimeException e, boolean tls, @NonNull String service) {
        Status st = e.getStatus();
        SSLException ssl = null;
        for (Throwable t = st.getCause() != null ? st.getCause() : e.getCause(); t != null; t = t.getCause()) {
            if (t instanceof SSLException s) {
                ssl = s;
                break;
            }
            if (t.getCause() == t) {
                break;
            }
        }
        if (ssl != null) {
            // Netty's OpenSSL engine reports "General OpenSslEngine problem" and puts the real
            // reason (for example a certificate path error) in the causes: show the deepest one.
            String m = String.valueOf(ssl.getMessage());
            StringBuilder all = new StringBuilder(m);
            Throwable deepest = ssl;
            for (Throwable t = ssl.getCause(); t != null && t != deepest; t = t.getCause()) {
                all.append(' ').append(t.getMessage());
                deepest = t;
            }
            if (deepest != ssl && deepest.getMessage() != null) {
                m = m + ": " + deepest.getMessage();
            }
            String lower = all.toString().toLowerCase(Locale.ROOT);
            String hint;
            if (lower.contains("certificate_required") || lower.contains("bad_certificate")
                    || lower.contains("certificate required")) {
                hint = service + " requires a client certificate (mutual TLS) and did not accept the one sent, "
                        + "if any. Choose a certificate credential signed by the service's client CA";
            } else if (lower.contains("pkix") || lower.contains("certification path")
                    || lower.contains("unable to find valid")) {
                hint = "the server certificate is not signed by the configured server CA";
            } else if (lower.contains("subject alternative") || lower.contains("no name matching")
                    || lower.contains("hostname")) {
                hint = "the server certificate does not match the address";
            } else if (lower.contains("not an ssl/tls record") || lower.contains("unrecognized ssl message")) {
                hint = "the service does not speak TLS on this port; turn TLS off only if " + service + " has no [tls] table";
            } else {
                hint = "check the server CA, the client certificate and the address";
            }
            return "TLS handshake with " + service + " failed: " + m + " (" + hint + ")";
        }
        if (st.getCode() == Status.Code.UNAUTHENTICATED) {
            return service + " rejected the call: " + st
                    + " (with mutual TLS, a client certificate signed by the service's client CA is required)";
        }
        if (!tls && st.getCode() == Status.Code.UNAVAILABLE) {
            return service + " not reachable: " + st + " (if " + service + " has a [tls] table, turn TLS on here)";
        }
        if (st.getCode() == Status.Code.FAILED_PRECONDITION && st.getDescription() != null
                && st.getDescription().startsWith(CONFIG_PROBLEM)) {
            return st.getDescription();
        }
        return service + " not reachable: " + st;
    }
}
