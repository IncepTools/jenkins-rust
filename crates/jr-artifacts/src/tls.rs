//! TLS and mutual TLS for the gRPC port (`docs/03-architecture.md` §3.5, `docs/08-security.md`).
//!
//! Modes:
//!
//! | Config | Behaviour |
//! |---|---|
//! | no `cert_file` | Plaintext. Allowed on a loopback address; elsewhere only with `allow_plaintext = true`, and with a loud warning |
//! | `cert_file` + `key_file` | Server-only TLS |
//! | ... + `client_ca_file` | Mutual TLS: every client must present a certificate signed by that CA |
//! | ... + `upload_without_client_cert = true` | Mutual TLS for the control plane (`BeginArchive`, `Commit`, `List`, `Stat`, `Read`, `Delete`); `Upload` also accepts clients without a certificate, because agents authenticate with the write token |

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use tonic::Request;
use tonic::transport::{Certificate, Identity, ServerTlsConfig};

/// The `[tls]` table of the `jr-artifacts` config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    /// PEM certificate chain of the server.
    pub cert_file: Option<PathBuf>,
    /// PEM private key of the server.
    pub key_file: Option<PathBuf>,
    /// PEM CA certificate(s) that sign client certificates. Set it to require mutual TLS.
    pub client_ca_file: Option<PathBuf>,
    /// With mutual TLS: let `Upload` callers connect without a client certificate (they still
    /// need a write token). Every other call still requires one.
    pub upload_without_client_cert: bool,
    /// Allow plaintext gRPC on a non-loopback address. Insecure; for trusted networks only.
    pub allow_plaintext: bool,
}

/// Errors loading the TLS configuration.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// `cert_file` and `key_file` must be set together.
    #[error("[tls] cert_file and key_file must be set together")]
    Incomplete,
    /// `client_ca_file` or `upload_without_client_cert` was set without a server certificate.
    #[error("[tls] client_ca_file and upload_without_client_cert need cert_file and key_file")]
    ClientAuthWithoutTls,
    /// `upload_without_client_cert` was set without `client_ca_file`.
    #[error("[tls] upload_without_client_cert needs client_ca_file")]
    OptionalWithoutCa,
    /// A file could not be read.
    #[error("cannot read TLS file {path}: {source}")]
    Read {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// Plaintext on a non-loopback address without `allow_plaintext = true`.
    #[error(
        "gRPC listen address {0} is not loopback and TLS is off; set [tls] cert_file and \
         key_file, or allow_plaintext = true to accept the risk"
    )]
    PlaintextNotAllowed(SocketAddr),
}

/// Whether client certificates are required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAuth {
    /// Server-only TLS.
    None,
    /// Every call needs a client certificate (checked in the TLS handshake).
    Required,
    /// Every call except `Upload` needs a client certificate (checked per call).
    ControlPlane,
}

/// Loaded TLS settings, ready for the server.
#[derive(Debug, Clone)]
pub struct TlsSettings {
    pub(crate) config: ServerTlsConfig,
    pub(crate) client_auth: ClientAuth,
}

impl TlsSettings {
    /// Whether and how client certificates are required.
    pub fn client_auth(&self) -> ClientAuth {
        self.client_auth
    }
}

/// Handshake timeout: a client that connects and sends nothing is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Selects `ring` as rustls' process-wide crypto provider. Safe to call more than once.
///
/// Needed because rustls only picks a provider by itself when exactly one is compiled in, and
/// jr-storage's cloud features bring in `aws-lc-rs` next to `ring`. Without this, the first TLS
/// handshake panics in such builds.
// rustls deprecates `ring::default_provider` because ring has no post-quantum key exchange.
// We keep ring because tonic's `tls-ring` feature is built on it. Moving to `aws-lc-rs` (post-quantum
// hybrid key exchange) is tracked in docs/components/logd.md, "Security review".
#[allow(deprecated)]
pub fn install_crypto_provider() {
    // An error only means a provider is already installed, which is what we want.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

impl TlsConfig {
    /// Reads the PEM files. Returns `None` for plaintext, after checking that plaintext is
    /// allowed on `listen`.
    pub fn load(&self, listen: SocketAddr) -> Result<Option<TlsSettings>, TlsError> {
        install_crypto_provider();
        let (cert, key) = match (&self.cert_file, &self.key_file) {
            (Some(c), Some(k)) => (c, k),
            (None, None) => {
                if self.client_ca_file.is_some() || self.upload_without_client_cert {
                    return Err(TlsError::ClientAuthWithoutTls);
                }
                if !listen.ip().is_loopback() && !self.allow_plaintext {
                    return Err(TlsError::PlaintextNotAllowed(listen));
                }
                return Ok(None);
            }
            _ => return Err(TlsError::Incomplete),
        };
        let identity = Identity::from_pem(read(cert)?, read(key)?);
        let mut config = ServerTlsConfig::new()
            .identity(identity)
            .timeout(HANDSHAKE_TIMEOUT);
        let client_auth = match &self.client_ca_file {
            Some(ca) => {
                config = config
                    .client_ca_root(Certificate::from_pem(read(ca)?))
                    .client_auth_optional(self.upload_without_client_cert);
                if self.upload_without_client_cert {
                    ClientAuth::ControlPlane
                } else {
                    ClientAuth::Required
                }
            }
            None if self.upload_without_client_cert => return Err(TlsError::OptionalWithoutCa),
            None => ClientAuth::None,
        };
        Ok(Some(TlsSettings {
            config,
            client_auth,
        }))
    }
}

fn read(path: &Path) -> Result<Vec<u8>, TlsError> {
    std::fs::read(path).map_err(|source| TlsError::Read {
        path: path.to_path_buf(),
        source,
    })
}

/// Whether the call came with a client certificate. rustls has already verified any
/// certificate that is present against `client_ca_file`.
pub(crate) fn has_client_cert<T>(req: &Request<T>) -> bool {
    req.peer_certs().is_some_and(|c| !c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn plaintext_rules() {
        let off = TlsConfig::default();
        assert!(off.load(addr("127.0.0.1:7421")).unwrap().is_none());
        assert!(off.load(addr("[::1]:7421")).unwrap().is_none());
        assert!(matches!(
            off.load(addr("0.0.0.0:7421")),
            Err(TlsError::PlaintextNotAllowed(_))
        ));
        let allowed = TlsConfig {
            allow_plaintext: true,
            ..TlsConfig::default()
        };
        assert!(allowed.load(addr("0.0.0.0:7421")).unwrap().is_none());
    }

    #[test]
    fn inconsistent_configs_rejected() {
        let only_cert = TlsConfig {
            cert_file: Some("c.pem".into()),
            ..TlsConfig::default()
        };
        assert!(matches!(
            only_cert.load(addr("127.0.0.1:1")),
            Err(TlsError::Incomplete)
        ));
        let ca_only = TlsConfig {
            client_ca_file: Some("ca.pem".into()),
            ..TlsConfig::default()
        };
        assert!(matches!(
            ca_only.load(addr("127.0.0.1:1")),
            Err(TlsError::ClientAuthWithoutTls)
        ));
        let missing = TlsConfig {
            cert_file: Some("/nonexistent/c.pem".into()),
            key_file: Some("/nonexistent/k.pem".into()),
            ..TlsConfig::default()
        };
        assert!(matches!(
            missing.load(addr("127.0.0.1:1")),
            Err(TlsError::Read { .. })
        ));
    }
}
