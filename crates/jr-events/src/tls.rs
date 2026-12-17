//! TLS and mutual TLS for the gRPC port (`docs/03-architecture.md` §3.5, `docs/08-security.md`).
//!
//! `jr-events` has no write tokens: its only caller is the controller's adapter, and
//! mutual TLS is what keeps everyone else out. Modes:
//!
//! | Config | Behaviour |
//! |---|---|
//! | no `cert_file` | Plaintext. Allowed on a loopback address; elsewhere only with `allow_plaintext = true`, and with a loud warning |
//! | `cert_file` + `key_file` | Server-only TLS. Any client that reaches the port can call every method; a warning is logged |
//! | ... + `client_ca_file` | Mutual TLS (recommended): every client must present a certificate signed by that CA |

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use tonic::transport::{Certificate, Identity, ServerTlsConfig};

/// The `[tls]` table of the `jr-events` config. It covers the gRPC port only; the webhook port
/// has no TLS of its own (terminate TLS in front of it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    /// PEM certificate chain of the server.
    pub cert_file: Option<PathBuf>,
    /// PEM private key of the server.
    pub key_file: Option<PathBuf>,
    /// PEM CA certificate(s) that sign client certificates. Set it to require mutual TLS.
    pub client_ca_file: Option<PathBuf>,
    /// Allow plaintext gRPC on a non-loopback address. Insecure; for trusted networks only.
    pub allow_plaintext: bool,
}

/// Errors loading the TLS configuration.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// `cert_file` and `key_file` must be set together.
    #[error("[tls] cert_file and key_file must be set together")]
    Incomplete,
    /// `client_ca_file` was set without a server certificate.
    #[error("[tls] client_ca_file needs cert_file and key_file")]
    ClientAuthWithoutTls,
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
}

/// Loaded TLS settings, ready for the server.
#[derive(Debug, Clone)]
pub struct TlsSettings {
    pub(crate) config: ServerTlsConfig,
    client_auth: ClientAuth,
}

impl TlsSettings {
    /// Whether client certificates are required.
    pub fn client_auth(&self) -> ClientAuth {
        self.client_auth
    }
}

/// Handshake timeout: a client that connects and sends nothing is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Selects `ring` as rustls' process-wide crypto provider. Safe to call more than once.
///
/// Needed because rustls only picks a provider by itself when exactly one is compiled in, and
/// jr-storage's cloud features bring in `aws-lc-rs` next to `ring` (same as `jr-logd`).
// rustls deprecates `ring::default_provider` because ring has no post-quantum key exchange.
// We keep ring because tonic's `tls-ring` feature is built on it; see docs/components/logd.md,
// "Security review".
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
                if self.client_ca_file.is_some() {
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
                config = config.client_ca_root(Certificate::from_pem(read(ca)?));
                ClientAuth::Required
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn plaintext_rules() {
        let off = TlsConfig::default();
        assert!(off.load(addr("127.0.0.1:7441")).unwrap().is_none());
        assert!(off.load(addr("[::1]:7441")).unwrap().is_none());
        assert!(matches!(
            off.load(addr("0.0.0.0:7441")),
            Err(TlsError::PlaintextNotAllowed(_))
        ));
        let allowed = TlsConfig {
            allow_plaintext: true,
            ..TlsConfig::default()
        };
        assert!(allowed.load(addr("0.0.0.0:7441")).unwrap().is_none());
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
