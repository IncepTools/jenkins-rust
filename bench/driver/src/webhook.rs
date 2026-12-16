//! GitHub-style push webhooks signed with `X-Hub-Signature-256`.

use std::fmt::Write as _;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::secret::Secret;
use crate::stats::Outcome;

type HmacSha256 = Hmac<Sha256>;

/// `sha256=<hex HMAC-SHA256(secret, body)>`, GitHub's `X-Hub-Signature-256` value.
pub fn signature(secret: &Secret, body: &[u8]) -> String {
    // HMAC accepts keys of any length, so this cannot fail.
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.expose().as_bytes()) else {
        return String::new();
    };
    mac.update(body);
    let mut out = String::from("sha256=");
    for b in mac.finalize().into_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A push event body for request `i`, spread over `repos` repositories. Uses only
/// placeholder names and the reserved `example.invalid` domain.
pub fn push_payload(i: u64, repos: u64) -> Vec<u8> {
    let repo = i % repos.max(1) + 1;
    let after = format!("{:040x}", u128::from(i) * 0x9E37_79B9 + 1);
    let before = format!("{:040x}", u128::from(i) * 0x9E37_79B9);
    let full_name = format!("bench/repo-{repo:04}");
    let body = serde_json::json!({
        "ref": "refs/heads/main",
        "before": before,
        "after": after,
        "repository": {
            "name": format!("repo-{repo:04}"),
            "full_name": full_name,
            "html_url": format!("https://git.example.invalid/{full_name}"),
            "clone_url": format!("https://git.example.invalid/{full_name}.git"),
            "default_branch": "main",
        },
        "pusher": { "name": "bench" },
        "head_commit": { "id": after, "message": format!("bench commit {i}") },
        "commits": [ { "id": after, "message": format!("bench commit {i}") } ],
    });
    body.to_string().into_bytes()
}

/// A delivery id in GUID form, derived from the request index.
pub fn delivery_id(i: u64) -> String {
    format!("00000000-0000-4000-8000-{:012x}", i & 0xFFFF_FFFF_FFFF)
}

/// Sends push event `i` to `url`. With a secret, the body is signed.
pub async fn send(
    client: &reqwest::Client,
    url: &str,
    secret: Option<&Secret>,
    i: u64,
    repos: u64,
) -> Outcome {
    let body = push_payload(i, repos);
    let mut req = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-GitHub-Event", "push")
        .header("X-GitHub-Delivery", delivery_id(i));
    if let Some(s) = secret {
        req = req.header("X-Hub-Signature-256", signature(s, &body));
    }
    crate::jenkins::outcome(req.body(body).send().await).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_github_test_vector() {
        // From GitHub's "Validating webhook deliveries" documentation.
        let s = Secret::new("It's a Secret to Everybody");
        assert_eq!(
            signature(&s, b"Hello, World!"),
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17"
        );
    }

    #[test]
    fn payload_is_json_and_spread_over_repos() {
        let a: serde_json::Value = serde_json::from_slice(&push_payload(0, 2)).unwrap();
        let b: serde_json::Value = serde_json::from_slice(&push_payload(1, 2)).unwrap();
        let c: serde_json::Value = serde_json::from_slice(&push_payload(2, 2)).unwrap();
        assert_eq!(a["repository"]["full_name"], "bench/repo-0001");
        assert_eq!(b["repository"]["full_name"], "bench/repo-0002");
        assert_eq!(c["repository"]["full_name"], "bench/repo-0001");
        assert_eq!(a["after"].as_str().unwrap().len(), 40);
        assert_eq!(delivery_id(5), "00000000-0000-4000-8000-000000000005");
    }
}
