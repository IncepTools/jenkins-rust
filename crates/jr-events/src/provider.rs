//! SCM providers: how each one names its headers and signs its webhooks.
//!
//! | Provider | Path | Event header | Delivery id header | Signature |
//! |---|---|---|---|---|
//! | GitHub | `/webhook/github` | `X-GitHub-Event` | `X-GitHub-Delivery` | `X-Hub-Signature-256: sha256=<hex HMAC-SHA256(secret, body)>` |
//! | GitLab | `/webhook/gitlab` | `X-Gitlab-Event` | `X-Gitlab-Event-UUID` | `X-Gitlab-Token: <secret>` (a shared token, not a signature) |
//! | Gitea | `/webhook/gitea` | `X-Gitea-Event` | `X-Gitea-Delivery` | `X-Gitea-Signature: <hex HMAC-SHA256(secret, body)>` |
//! | Bitbucket | `/webhook/bitbucket` | `X-Event-Key` | `X-Request-UUID`, else `X-Request-Id` | `X-Hub-Signature: sha256=<hex HMAC-SHA256(secret, body)>` |
//!
//! Header names and signature formats follow each provider's public webhook documentation;
//! they are pinned by unit tests (GitHub's published test vector included) but have not yet
//! been checked against recorded deliveries from every provider.
//!
//! Every comparison of secret material is constant time. Unsigned webhooks are always
//! rejected (`docs/08-security.md`).

use std::fmt;

use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use jr_proto::events::v1 as pb;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// An SCM provider that can send webhooks to `jr-events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// GitHub (github.com and GitHub Enterprise Server).
    GitHub,
    /// GitLab.
    GitLab,
    /// Gitea (and Forgejo, which sends the same headers).
    Gitea,
    /// Bitbucket (Cloud and Data Center/Server, both sign with `X-Hub-Signature`).
    Bitbucket,
}

/// Most bytes (names and values) of the headers kept with one event. Providers send well
/// under 1 KiB; the limit keeps an event's stored size, and its gRPC message, bounded by the
/// payload limit plus a small constant (R4).
pub const MAX_KEPT_HEADER_BYTES: usize = 16 * 1024;

/// Every provider, in a fixed order.
pub const PROVIDERS: [Provider; 4] = [
    Provider::GitHub,
    Provider::GitLab,
    Provider::Gitea,
    Provider::Bitbucket,
];

/// Why a webhook's signature was rejected. All of these map to HTTP 401.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    /// The signature header is missing.
    #[error("signature header {0} is missing")]
    Missing(&'static str),
    /// The signature header is not in the provider's format.
    #[error("signature header {0} is malformed")]
    Malformed(&'static str),
    /// The signature does not match the body and the configured secret.
    #[error("signature does not match")]
    Mismatch,
}

/// A webhook secret. Its `Debug` output never shows the value.
#[derive(Clone)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// Wraps `bytes`. Leading and trailing ASCII whitespace (such as the newline at the end of
    /// a secret file) is removed.
    pub fn new(bytes: &[u8]) -> Self {
        Self(bytes.trim_ascii().to_vec())
    }

    /// Whether the secret is empty (after trimming). An empty secret is refused at start-up.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl Provider {
    /// Parses the `/webhook/<name>` path segment.
    pub fn from_path(name: &str) -> Option<Self> {
        match name {
            "github" => Some(Self::GitHub),
            "gitlab" => Some(Self::GitLab),
            "gitea" => Some(Self::Gitea),
            "bitbucket" => Some(Self::Bitbucket),
            _ => None,
        }
    }

    /// The `/webhook/<name>` path segment, also used as the metrics label.
    pub fn name(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Gitea => "gitea",
            Self::Bitbucket => "bitbucket",
        }
    }

    /// The wire enum value.
    pub fn to_proto(self) -> pb::Provider {
        match self {
            Self::GitHub => pb::Provider::Github,
            Self::GitLab => pb::Provider::Gitlab,
            Self::Gitea => pb::Provider::Gitea,
            Self::Bitbucket => pb::Provider::Bitbucket,
        }
    }

    /// The header that names the event type.
    pub fn event_header(self) -> &'static str {
        match self {
            Self::GitHub => "x-github-event",
            Self::GitLab => "x-gitlab-event",
            Self::Gitea => "x-gitea-event",
            Self::Bitbucket => "x-event-key",
        }
    }

    fn delivery_headers(self) -> &'static [&'static str] {
        match self {
            Self::GitHub => &["x-github-delivery"],
            Self::GitLab => &["x-gitlab-event-uuid"],
            Self::Gitea => &["x-gitea-delivery"],
            Self::Bitbucket => &["x-request-uuid", "x-request-id"],
        }
    }

    /// Headers kept with the event and forwarded to the plugin endpoint, besides
    /// `content-type` and `user-agent`. Shared-secret tokens (`X-Gitlab-Token`) are never kept,
    /// so they are never written to the queue.
    fn kept_headers(self) -> &'static [&'static str] {
        match self {
            Self::GitHub => &[
                "x-github-event",
                "x-github-delivery",
                "x-github-hook-id",
                "x-github-hook-installation-target-id",
                "x-github-hook-installation-target-type",
                "x-hub-signature",
                "x-hub-signature-256",
            ],
            Self::GitLab => &[
                "x-gitlab-event",
                "x-gitlab-event-uuid",
                "x-gitlab-webhook-uuid",
                "x-gitlab-instance",
            ],
            Self::Gitea => &[
                "x-gitea-event",
                "x-gitea-event-type",
                "x-gitea-delivery",
                "x-gitea-signature",
                "x-gogs-event",
                "x-gogs-event-type",
                "x-gogs-delivery",
                "x-gogs-signature",
                "x-github-event",
                "x-github-event-type",
                "x-github-delivery",
                "x-hub-signature",
                "x-hub-signature-256",
            ],
            Self::Bitbucket => &[
                "x-event-key",
                "x-request-id",
                "x-request-uuid",
                "x-hook-uuid",
                "x-attempt-number",
                "x-hub-signature",
            ],
        }
    }

    /// The event type, or `None` if the header is missing or not visible ASCII.
    pub fn event_type(self, headers: &HeaderMap) -> Option<String> {
        header_str(headers, self.event_header())
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    }

    /// The delivery id, or an empty string if the provider sent none.
    pub fn delivery_id(self, headers: &HeaderMap) -> String {
        self.delivery_headers()
            .iter()
            .find_map(|h| header_str(headers, h).filter(|v| !v.is_empty()))
            .unwrap_or_default()
            .to_owned()
    }

    /// The headers to keep with the event, in the order received.
    pub fn kept(self, headers: &HeaderMap) -> Vec<pb::Header> {
        let keep = self.kept_headers();
        headers
            .iter()
            .filter(|(name, _)| {
                let n = name.as_str();
                n == "content-type" || n == "user-agent" || keep.contains(&n)
            })
            .filter_map(|(name, value)| {
                Some(pb::Header {
                    name: name.as_str().to_owned(),
                    value: value.to_str().ok()?.to_owned(),
                })
            })
            .collect()
    }

    /// Checks the webhook's signature (or token) against `secret`. CPU work proportional to
    /// the body size: call it from `spawn_blocking` for large bodies.
    ///
    /// # Errors
    ///
    /// [`SignatureError`] when the header is missing, malformed or does not match.
    pub fn verify(
        self,
        secret: &Secret,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<(), SignatureError> {
        match self {
            Self::GitHub => verify_hmac(secret, headers, body, "x-hub-signature-256", true),
            Self::Bitbucket => verify_hmac(secret, headers, body, "x-hub-signature", true),
            Self::Gitea => verify_hmac(secret, headers, body, "x-gitea-signature", false),
            Self::GitLab => {
                const NAME: &str = "x-gitlab-token";
                let token = headers.get(NAME).ok_or(SignatureError::Missing(NAME))?;
                if constant_time_eq(token.as_bytes(), &secret.0) {
                    Ok(())
                } else {
                    Err(SignatureError::Mismatch)
                }
            }
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn verify_hmac(
    secret: &Secret,
    headers: &HeaderMap,
    body: &[u8],
    name: &'static str,
    prefixed: bool,
) -> Result<(), SignatureError> {
    let value = header_str(headers, name).ok_or(SignatureError::Missing(name))?;
    let hex = if prefixed {
        value
            .strip_prefix("sha256=")
            .ok_or(SignatureError::Malformed(name))?
    } else {
        value
    };
    let mac = decode_hex(hex.trim()).ok_or(SignatureError::Malformed(name))?;
    if mac.len() != 32 {
        return Err(SignatureError::Malformed(name));
    }
    let mut expected =
        HmacSha256::new_from_slice(&secret.0).map_err(|_| SignatureError::Mismatch)?;
    expected.update(body);
    // `verify_slice` compares in constant time.
    expected
        .verify_slice(&mac)
        .map_err(|_| SignatureError::Mismatch)
}

/// Decodes lower- or upper-case hex; `None` for odd length or a non-hex character.
fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    bytes
        .chunks_exact(2)
        .map(|pair| match pair {
            [hi, lo] => Some((hex_value(*hi)? << 4) | hex_value(*lo)?),
            _ => None,
        })
        .collect()
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Compares in time that depends only on the lengths, never on where the bytes differ.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut s, b| {
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}"));
            s
        })
    }

    fn sign(secret: &[u8], body: &[u8]) -> String {
        let mut mac = HmacSha256::new_from_slice(secret).unwrap();
        mac.update(body);
        hex(&mac.finalize().into_bytes())
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn github_published_test_vector() {
        // From GitHub's "Validating webhook deliveries" documentation.
        let secret = Secret::new(b"It's a Secret to Everybody");
        let h = headers(&[(
            "x-hub-signature-256",
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17",
        )]);
        assert_eq!(
            Provider::GitHub.verify(&secret, &h, b"Hello, World!"),
            Ok(())
        );
        assert_eq!(
            Provider::GitHub.verify(&secret, &h, b"Hello, World?"),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn signature_formats() {
        let secret = Secret::new(b"s3cret\n");
        let body = b"{\"a\":1}";
        let sig = sign(b"s3cret", body);
        let prefixed = format!("sha256={sig}");
        assert_eq!(
            Provider::Bitbucket.verify(&secret, &headers(&[("x-hub-signature", &prefixed)]), body),
            Ok(())
        );
        assert_eq!(
            Provider::Gitea.verify(&secret, &headers(&[("x-gitea-signature", &sig)]), body),
            Ok(())
        );
        // Upper-case hex is accepted too.
        assert_eq!(
            Provider::Gitea.verify(
                &secret,
                &headers(&[("x-gitea-signature", &sig.to_uppercase())]),
                body
            ),
            Ok(())
        );
        // Gitea's header has no prefix; GitHub's must have one.
        assert_eq!(
            Provider::GitHub.verify(&secret, &headers(&[("x-hub-signature-256", &sig)]), body),
            Err(SignatureError::Malformed("x-hub-signature-256"))
        );
        assert_eq!(
            Provider::GitHub.verify(&secret, &HeaderMap::new(), body),
            Err(SignatureError::Missing("x-hub-signature-256"))
        );
        for bad in ["sha256=abc", "sha256=zz", "sha256=abcd"] {
            assert_eq!(
                Provider::GitHub.verify(&secret, &headers(&[("x-hub-signature-256", bad)]), body),
                Err(SignatureError::Malformed("x-hub-signature-256")),
                "{bad}"
            );
        }
    }

    #[test]
    fn gitlab_token() {
        let secret = Secret::new(b"tok");
        let ok = headers(&[("x-gitlab-token", "tok")]);
        assert_eq!(Provider::GitLab.verify(&secret, &ok, b""), Ok(()));
        for wrong in ["tok2", "to", "TOK"] {
            let h = headers(&[("x-gitlab-token", wrong)]);
            assert_eq!(
                Provider::GitLab.verify(&secret, &h, b""),
                Err(SignatureError::Mismatch)
            );
        }
        assert_eq!(
            Provider::GitLab.verify(&secret, &HeaderMap::new(), b""),
            Err(SignatureError::Missing("x-gitlab-token"))
        );
    }

    #[test]
    fn names_roundtrip_and_headers() {
        for p in PROVIDERS {
            assert_eq!(Provider::from_path(p.name()), Some(p));
            assert_ne!(p.to_proto(), pb::Provider::Unspecified);
        }
        assert_eq!(Provider::from_path("svn"), None);

        let h = headers(&[
            ("content-type", "application/json"),
            ("x-gitlab-event", "Push Hook"),
            ("x-gitlab-token", "secret-must-not-be-kept"),
            ("x-gitlab-event-uuid", "u-1"),
            ("cookie", "nope"),
        ]);
        let kept = Provider::GitLab.kept(&h);
        let names: Vec<&str> = kept.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names,
            ["content-type", "x-gitlab-event", "x-gitlab-event-uuid"]
        );
        assert_eq!(
            Provider::GitLab.event_type(&h).as_deref(),
            Some("Push Hook")
        );
        assert_eq!(Provider::GitLab.delivery_id(&h), "u-1");
        assert_eq!(Provider::GitHub.event_type(&h), None);
        assert_eq!(Provider::GitHub.delivery_id(&h), "");

        let bb = headers(&[("x-request-id", "r-1")]);
        assert_eq!(Provider::Bitbucket.delivery_id(&bb), "r-1");
        let bb2 = headers(&[("x-request-id", "r-1"), ("x-request-uuid", "u-2")]);
        assert_eq!(Provider::Bitbucket.delivery_id(&bb2), "u-2");
    }

    #[test]
    fn secret_is_redacted_and_trimmed() {
        let s = Secret::new(b"  abc \n");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert!(!s.is_empty());
        assert!(Secret::new(b"\n").is_empty());
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
