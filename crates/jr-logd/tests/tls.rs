//! TLS and mutual TLS on the gRPC port. Certificates (ECDSA P-256) are generated at test time:
//! `ring` makes and signs with the keys, the `x509_cert` builder assembles the certificates.
//! They are written to a temporary directory; no key files live in the repository.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr as _;
use std::time::Duration;

use jr_logd::{
    ClientAuth, LogServiceConfig, LogStore, LogStoreOptions, LogdService, ServeOptions, TlsConfig,
    TokenKey,
};
use jr_proto::logd::v1 as pb;
use jr_storage::MemoryStore;
use pb::log_service_client::LogServiceClient;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
use tonic::Code;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Identity};
use x509_cert::builder::{Builder as _, CertificateBuilder, Profile};
use x509_cert::der::asn1::{AnyRef, BitString, BitStringRef, Ia5String};
use x509_cert::der::oid::ObjectIdentifier;
use x509_cert::der::pem::LineEnding;
use x509_cert::der::{Document, EncodePem as _};
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{ExtendedKeyUsage, SubjectAltName};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::{
    AlgorithmIdentifierOwned, AlgorithmIdentifierRef, DynSignatureAlgorithmIdentifier,
    EncodePublicKey, SignatureBitStringEncoding, SubjectPublicKeyInfoOwned,
    SubjectPublicKeyInfoRef,
};
use x509_cert::time::Validity;

/// id-kp-serverAuth and id-kp-clientAuth (RFC 5280 §4.2.1.12).
const SERVER_AUTH: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.1");
const CLIENT_AUTH: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.2");
const CA_NAME: &str = "CN=jr-logd test CA";
/// id-ecPublicKey, secp256r1 (prime256v1) and ecdsa-with-SHA256 (RFC 5480, RFC 5758).
const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const SECP256R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const ECDSA_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");

/// A P-256 key from `ring`, adapted to the traits the `x509_cert` builder needs.
struct TestKey {
    pair: EcdsaKeyPair,
    pkcs8: Vec<u8>,
}

#[derive(Clone)]
struct TestPublicKey(Vec<u8>);

struct TestSignature(Vec<u8>);

impl TestKey {
    fn generate() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .unwrap()
            .as_ref()
            .to_vec();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8, &rng).unwrap();
        Self { pair, pkcs8 }
    }

    fn spki(&self) -> SubjectPublicKeyInfoOwned {
        let der = signature::Keypair::verifying_key(self)
            .to_public_key_der()
            .unwrap();
        SubjectPublicKeyInfoOwned::try_from(der.as_bytes()).unwrap()
    }

    fn pem(&self) -> String {
        x509_cert::der::pem::encode_string("PRIVATE KEY", LineEnding::LF, &self.pkcs8).unwrap()
    }
}

impl signature::Keypair for TestKey {
    type VerifyingKey = TestPublicKey;
    fn verifying_key(&self) -> TestPublicKey {
        TestPublicKey(self.pair.public_key().as_ref().to_vec())
    }
}

impl EncodePublicKey for TestPublicKey {
    fn to_public_key_der(&self) -> x509_cert::spki::Result<Document> {
        let spki = SubjectPublicKeyInfoRef {
            algorithm: AlgorithmIdentifierRef {
                oid: EC_PUBLIC_KEY,
                parameters: Some(AnyRef::from(&SECP256R1)),
            },
            subject_public_key: BitStringRef::from_bytes(&self.0)?,
        };
        Ok(Document::encode_msg(&spki)?)
    }
}

impl DynSignatureAlgorithmIdentifier for TestKey {
    fn signature_algorithm_identifier(&self) -> x509_cert::spki::Result<AlgorithmIdentifierOwned> {
        Ok(AlgorithmIdentifierOwned {
            oid: ECDSA_SHA256,
            parameters: None,
        })
    }
}

impl signature::Signer<TestSignature> for TestKey {
    fn try_sign(&self, msg: &[u8]) -> Result<TestSignature, signature::Error> {
        self.pair
            .sign(&SystemRandom::new(), msg)
            .map(|s| TestSignature(s.as_ref().to_vec()))
            .map_err(|_| signature::Error::new())
    }
}

impl SignatureBitStringEncoding for TestSignature {
    fn to_bitstring(&self) -> x509_cert::der::Result<BitString> {
        BitString::from_bytes(&self.0)
    }
}

/// Signs a leaf certificate for `cn` (also the DNS name) with the CA key.
fn leaf(serial: u32, cn: &str, usage: ObjectIdentifier, ca_key: &TestKey) -> (String, String) {
    let key = TestKey::generate();
    let spki = key.spki();
    let profile = Profile::Leaf {
        issuer: Name::from_str(CA_NAME).unwrap(),
        enable_key_agreement: false,
        enable_key_encipherment: false,
    };
    let mut builder = CertificateBuilder::new(
        profile,
        SerialNumber::from(serial),
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        Name::from_str(&format!("CN={cn}")).unwrap(),
        spki,
        ca_key,
    )
    .unwrap();
    builder
        .add_extension(&SubjectAltName(vec![GeneralName::DnsName(
            Ia5String::new(cn).unwrap(),
        )]))
        .unwrap();
    builder
        .add_extension(&ExtendedKeyUsage(vec![usage]))
        .unwrap();
    let cert = builder.build::<TestSignature>().unwrap();
    (cert.to_pem(LineEnding::LF).unwrap(), key.pem())
}

/// A throwaway CA with a server certificate for `localhost` and one client certificate.
struct Pki {
    dir: tempfile::TempDir,
    ca_pem: String,
    client_cert: String,
    client_key: String,
}

impl Pki {
    fn new() -> Self {
        let ca_key = TestKey::generate();
        let ca_spki = ca_key.spki();
        let ca = CertificateBuilder::new(
            Profile::Root,
            SerialNumber::from(1u32),
            Validity::from_now(Duration::from_secs(3600)).unwrap(),
            Name::from_str(CA_NAME).unwrap(),
            ca_spki,
            &ca_key,
        )
        .unwrap()
        .build::<TestSignature>()
        .unwrap();
        let ca_pem = ca.to_pem(LineEnding::LF).unwrap();
        let (server_cert, server_key) = leaf(2, "localhost", SERVER_AUTH, &ca_key);
        let (client_cert, client_key) = leaf(3, "jenkins-adapter", CLIENT_AUTH, &ca_key);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("server.crt"), server_cert).unwrap();
        std::fs::write(dir.path().join("server-key"), server_key).unwrap();
        std::fs::write(dir.path().join("ca.crt"), &ca_pem).unwrap();
        Self {
            dir,
            ca_pem,
            client_cert,
            client_key,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn config(&self, mtls: bool, append_without_client_cert: bool) -> TlsConfig {
        TlsConfig {
            cert_file: Some(self.path("server.crt")),
            key_file: Some(self.path("server-key")),
            client_ca_file: mtls.then(|| self.path("ca.crt")),
            append_without_client_cert,
            allow_plaintext: false,
        }
    }
}

async fn start(tls: &TlsConfig, expect: ClientAuth) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let settings = tls.load(addr).unwrap().unwrap();
    assert_eq!(settings.client_auth(), expect);
    let service = LogdService::new(
        LogStore::new(MemoryStore::new(), LogStoreOptions::default()),
        LogServiceConfig::default(),
        TokenKey::new(&[3; 32]).unwrap(),
    );
    let options = ServeOptions {
        tls: Some(settings),
        health: None,
    };
    tokio::spawn(jr_logd::serve(
        listener,
        service,
        options,
        std::future::pending(),
    ));
    addr
}

async fn client(
    addr: SocketAddr,
    pki: &Pki,
    with_cert: bool,
) -> Result<LogServiceClient<Channel>, tonic::transport::Error> {
    // The client side needs a provider too; with all features on, rustls can't pick one alone.
    jr_logd::install_crypto_provider();
    let mut tls = ClientTlsConfig::new()
        .ca_certificate(Certificate::from_pem(&pki.ca_pem))
        .domain_name("localhost");
    if with_cert {
        tls = tls.identity(Identity::from_pem(&pki.client_cert, &pki.client_key));
    }
    let channel = Channel::from_shared(format!("https://localhost:{}", addr.port()))
        .unwrap()
        .tls_config(tls)?
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(5))
        .connect()
        .await?;
    Ok(LogServiceClient::new(channel))
}

async fn stat(c: &mut LogServiceClient<Channel>) -> Result<pb::StatResponse, tonic::Status> {
    c.stat(pb::StatRequest {
        build: Some(pb::BuildRef {
            job: "job".into(),
            number: 1,
        }),
    })
    .await
    .map(tonic::Response::into_inner)
}

#[tokio::test]
async fn server_only_tls_accepts_clients_that_trust_the_ca() {
    let pki = Pki::new();
    let addr = start(&pki.config(false, false), ClientAuth::None).await;
    let mut c = client(addr, &pki, false).await.unwrap();
    assert!(!stat(&mut c).await.unwrap().exists);
}

#[tokio::test]
async fn mtls_accepts_a_client_certificate_from_the_ca() {
    let pki = Pki::new();
    let addr = start(&pki.config(true, false), ClientAuth::Required).await;
    let mut c = client(addr, &pki, true).await.unwrap();
    assert!(!stat(&mut c).await.unwrap().exists);
}

#[tokio::test]
async fn mtls_rejects_a_client_without_certificate() {
    let pki = Pki::new();
    let addr = start(&pki.config(true, false), ClientAuth::Required).await;
    // With TLS 1.3 the handshake may "succeed" on the client side; the server's rejection then
    // shows up on the first call.
    match client(addr, &pki, false).await {
        Err(_) => {}
        Ok(mut c) => {
            stat(&mut c).await.unwrap_err();
        }
    }
}

#[tokio::test]
async fn tls_port_rejects_a_plaintext_client() {
    let pki = Pki::new();
    let addr = start(&pki.config(false, false), ClientAuth::None).await;
    let result = async {
        let channel = Channel::from_shared(format!("http://{addr}"))
            .unwrap()
            .timeout(Duration::from_secs(5))
            .connect()
            .await?;
        Ok::<_, tonic::transport::Error>(LogServiceClient::new(channel))
    }
    .await;
    match result {
        Err(_) => {}
        Ok(mut c) => {
            stat(&mut c).await.unwrap_err();
        }
    }
}

#[tokio::test]
async fn control_plane_mode_lets_agents_append_without_certificate() {
    let pki = Pki::new();
    let addr = start(&pki.config(true, true), ClientAuth::ControlPlane).await;

    // The adapter (with a certificate) opens the log.
    let mut adapter = client(addr, &pki, true).await.unwrap();
    let token = adapter
        .open(pb::OpenRequest {
            build: Some(pb::BuildRef {
                job: "job".into(),
                number: 1,
            }),
        })
        .await
        .unwrap()
        .into_inner()
        .write_token;

    // The agent (no certificate) may Append with the token, but nothing else.
    let mut agent = client(addr, &pki, false).await.unwrap();
    let len = agent
        .append(tokio_stream::iter(vec![pb::AppendRequest {
            write_token: token,
            data: b"hello\n".to_vec(),
        }]))
        .await
        .unwrap()
        .into_inner()
        .length;
    assert_eq!(len, 6);
    assert_eq!(
        stat(&mut agent).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    assert_eq!(stat(&mut adapter).await.unwrap().length, 6);
}
