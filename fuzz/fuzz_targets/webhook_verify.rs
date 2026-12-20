//! Webhook signature check and payload normalisation: on the internet-facing port,
//! `Provider::verify` sees whatever a sender puts in the signature header, and
//! `Normalized::from_payload` reads the body of every webhook that passed it.
//!
//! Oracles:
//! - neither ever panics, for any provider, header, secret, event type or body;
//! - `verify` accepts only the genuine HMAC-SHA256 of the body (GitHub, Gitea, Bitbucket) or
//!   the exact token (GitLab): the fuzzer cannot forge one;
//! - the genuine signature of any body is accepted;
//! - normalised fields stay bounded: at most `MAX_REPOSITORY_URLS` distinct URLs, every
//!   string at most 1024 bytes and free of control characters, and only an `Updated` ref
//!   change may be coalesced.
#![no_main]

use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue};
use jr_events::{MAX_REPOSITORY_URLS, Normalized, PROVIDERS, Provider, RefChange, Secret};
use libfuzzer_sys::fuzz_target;
use sha2::Sha256;

fn hmac_hex(secret: &[u8], body: &[u8]) -> String {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(body);
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn signature_header(p: Provider) -> &'static str {
    match p {
        Provider::GitHub => "x-hub-signature-256",
        Provider::Bitbucket => "x-hub-signature",
        Provider::Gitea => "x-gitea-signature",
        Provider::GitLab => "x-gitlab-token",
    }
}

fn genuine(p: Provider, secret: &[u8], body: &[u8]) -> String {
    match p {
        Provider::GitHub | Provider::Bitbucket => format!("sha256={}", hmac_hex(secret, body)),
        Provider::Gitea => hmac_hex(secret, body),
        Provider::GitLab => String::from_utf8_lossy(secret).into_owned(),
    }
}

fn bounded(s: &str) -> bool {
    s.len() <= 1024 && !s.chars().any(char::is_control)
}

fuzz_target!(|input: (u8, &str, &[u8], &str, &[u8])| {
    let (which, sig, secret_bytes, event_type, body) = input;
    let provider = PROVIDERS[usize::from(which) % PROVIDERS.len()];
    let secret = Secret::new(secret_bytes);
    if secret.is_empty() {
        return; // refused at start-up
    }
    let trimmed = secret_bytes.trim_ascii();

    // Hostile header: accepted only if it is the genuine signature or token.
    if let Ok(value) = HeaderValue::from_str(sig) {
        let mut headers = HeaderMap::new();
        headers.insert(signature_header(provider), value);
        if provider.verify(&secret, &headers, body).is_ok() {
            if provider == Provider::GitLab {
                assert_eq!(sig.as_bytes(), trimmed, "GitLab accepted a wrong token");
            } else {
                // The MAC as `verify` reads it: prefix removed, hex trimmed, any case.
                let hex = match provider {
                    Provider::Gitea => Some(sig),
                    _ => sig.strip_prefix("sha256="),
                };
                let got = hex.map(|h| h.trim().to_ascii_lowercase());
                assert_eq!(
                    got.as_deref(),
                    Some(hmac_hex(trimmed, body).as_str()),
                    "verify accepted a forged signature"
                );
            }
        }
    }

    // The genuine signature is accepted.
    if let Ok(value) = HeaderValue::from_str(&genuine(provider, trimmed, body)) {
        let mut headers = HeaderMap::new();
        headers.insert(signature_header(provider), value);
        assert!(
            provider.verify(&secret, &headers, body).is_ok(),
            "genuine signature rejected"
        );
    }

    let n = Normalized::from_payload(provider, event_type, body);
    assert!(n.repository_urls.len() <= MAX_REPOSITORY_URLS);
    for (i, u) in n.repository_urls.iter().enumerate() {
        assert!(!u.is_empty() && bounded(u));
        assert!(!n.repository_urls[..i].contains(u), "repeated URL");
    }
    for s in [&n.repository, &n.git_ref, &n.head] {
        assert!(bounded(s));
    }
    assert_eq!(n.ref_update, n.ref_change == RefChange::Updated);
});
