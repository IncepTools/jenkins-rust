package io.github.jenkinsrust.logd;

import java.io.File;
import java.io.IOException;
import java.io.StringWriter;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.PrivateKey;
import java.security.cert.X509Certificate;
import java.security.spec.ECGenParameterSpec;
import java.util.Date;
import java.util.concurrent.atomic.AtomicLong;
import org.bouncycastle.asn1.x500.X500Name;
import org.bouncycastle.asn1.x509.BasicConstraints;
import org.bouncycastle.asn1.x509.ExtendedKeyUsage;
import org.bouncycastle.asn1.x509.Extension;
import org.bouncycastle.asn1.x509.GeneralName;
import org.bouncycastle.asn1.x509.GeneralNames;
import org.bouncycastle.asn1.x509.KeyPurposeId;
import org.bouncycastle.asn1.x509.KeyUsage;
import org.bouncycastle.cert.X509v3CertificateBuilder;
import org.bouncycastle.cert.jcajce.JcaX509CertificateConverter;
import org.bouncycastle.cert.jcajce.JcaX509v3CertificateBuilder;
import org.bouncycastle.openssl.jcajce.JcaPEMWriter;
import org.bouncycastle.operator.jcajce.JcaContentSignerBuilder;

/**
 * Throwaway certificates made at test time in a temporary directory: a CA, a server certificate
 * for {@code localhost}/{@code 127.0.0.1}, and a client certificate. Nothing is committed; the
 * files have no {@code .pem}/{@code .key} names so no secret scanner mistakes them for real ones.
 */
final class TestCerts {

    private static final AtomicLong SERIAL = new AtomicLong(System.currentTimeMillis());

    final File dir;
    final File caCert;
    final File serverCert;
    final File serverKey;
    final String caPem;
    final String clientCertPem;
    final String clientKeyPem;
    /** A second CA that signed nothing used here: for "wrong CA" tests. */
    final String otherCaPem;

    TestCerts(File dir) throws Exception {
        this.dir = dir;
        KeyPair caKeys = keys();
        X509Certificate ca = sign("CN=jr-logd test CA", caKeys.getPublic(), "CN=jr-logd test CA", caKeys.getPrivate(),
                true, null, null);
        KeyPair serverKeys = keys();
        X509Certificate server = sign("CN=localhost", serverKeys.getPublic(), "CN=jr-logd test CA", caKeys.getPrivate(),
                false, KeyPurposeId.id_kp_serverAuth, new GeneralNames(new GeneralName[] {
                    new GeneralName(GeneralName.dNSName, "localhost"),
                    new GeneralName(GeneralName.iPAddress, "127.0.0.1")}));
        KeyPair clientKeys = keys();
        X509Certificate client = sign("CN=jenkins-controller", clientKeys.getPublic(), "CN=jr-logd test CA",
                caKeys.getPrivate(), false, KeyPurposeId.id_kp_clientAuth, null);
        KeyPair otherKeys = keys();
        X509Certificate other = sign("CN=other CA", otherKeys.getPublic(), "CN=other CA", otherKeys.getPrivate(),
                true, null, null);

        caPem = pem(ca);
        otherCaPem = pem(other);
        clientCertPem = pem(client);
        clientKeyPem = pem(new org.bouncycastle.openssl.jcajce.JcaPKCS8Generator(clientKeys.getPrivate(), null).generate());
        caCert = write("ca.crt", caPem);
        serverCert = write("server.crt", pem(server));
        serverKey = write("server-key.p8",
                pem(new org.bouncycastle.openssl.jcajce.JcaPKCS8Generator(serverKeys.getPrivate(), null).generate()));
    }

    private File write(String name, String text) throws IOException {
        File f = new File(dir, name);
        Files.writeString(f.toPath(), text, StandardCharsets.US_ASCII);
        return f;
    }

    private static KeyPair keys() throws Exception {
        KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
        g.initialize(new ECGenParameterSpec("secp256r1"));
        return g.generateKeyPair();
    }

    private static X509Certificate sign(String subject, java.security.PublicKey key, String issuer, PrivateKey issuerKey,
            boolean isCa, KeyPurposeId purpose, GeneralNames san) throws Exception {
        long now = System.currentTimeMillis();
        X509v3CertificateBuilder b = new JcaX509v3CertificateBuilder(new X500Name(issuer),
                BigInteger.valueOf(SERIAL.incrementAndGet()), new Date(now - 60_000), new Date(now + 86_400_000L),
                new X500Name(subject), key);
        b.addExtension(Extension.basicConstraints, true, new BasicConstraints(isCa));
        if (isCa) {
            b.addExtension(Extension.keyUsage, true, new KeyUsage(KeyUsage.keyCertSign | KeyUsage.cRLSign));
        } else {
            b.addExtension(Extension.keyUsage, true, new KeyUsage(KeyUsage.digitalSignature));
            b.addExtension(Extension.extendedKeyUsage, false, new ExtendedKeyUsage(purpose));
        }
        if (san != null) {
            b.addExtension(Extension.subjectAlternativeName, false, san);
        }
        return new JcaX509CertificateConverter().getCertificate(
                b.build(new JcaContentSignerBuilder("SHA256withECDSA").build(issuerKey)));
    }

    private static String pem(Object o) throws IOException {
        StringWriter w = new StringWriter();
        try (JcaPEMWriter p = new JcaPEMWriter(w)) {
            p.writeObject(o);
        }
        return w.toString();
    }
}
