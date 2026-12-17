//! Reads the repository, ref and head commit out of a webhook payload.
//!
//! Normalisation never rejects a webhook: a payload that is not JSON, or an event type this
//! module does not know, still goes into the queue unchanged, just without a repository or
//! ref, and it is never coalesced. The fields are used for coalescing, per-repository rate
//! limits and the status page; the adapter forwards the original payload.
//!
//! | Provider | Push event | Repository | Ref | Head | Before |
//! |---|---|---|---|---|---|
//! | GitHub, Gitea | `push` | `repository.full_name` | `ref` | `after` | `before` |
//! | GitLab | `Push Hook` | `project.path_with_namespace` | `ref` | `after` | `before` |
//! | Bitbucket Data Center | `repo:refs_changed` (one change only) | `repository.project.key` + `/` + `repository.slug` | `changes[0].ref.id` | `changes[0].toHash` | `changes[0].fromHash` |
//! | Bitbucket Cloud | `repo:push` | `repository.full_name` | not read | not read | not read |
//!
//! Field names follow each provider's public payload documentation and the payloads sent by
//! `jr-bench-driver`; recorded deliveries for every provider are still to be added as fixtures.

use serde_json::Value;

use crate::Provider;

/// Longest repository, ref or commit string kept; longer values are treated as missing (R4).
const MAX_FIELD_LEN: usize = 1024;

/// What `jr-events` understood about one webhook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Normalized {
    /// `owner/name`; empty if unknown.
    pub repository: String,
    /// Full ref of a push; empty for other events.
    pub git_ref: String,
    /// Head commit after a push; empty for other events.
    pub head: String,
    /// Whether this is an ordinary update of an existing ref (not a create or delete), which is
    /// the only kind of event that may be coalesced with another.
    pub ref_update: bool,
}

impl Normalized {
    /// Reads `body` as sent by `provider` with event type `event_type`. CPU work proportional
    /// to the body size: call it from `spawn_blocking` for large bodies.
    pub fn from_payload(provider: Provider, event_type: &str, body: &[u8]) -> Self {
        let Ok(json) = serde_json::from_slice::<Value>(body) else {
            return Self::default();
        };
        match (provider, event_type) {
            (Provider::GitHub | Provider::Gitea, "push") => {
                push(&json, field(&json, &["repository", "full_name"]))
            }
            (Provider::GitHub | Provider::Gitea, _) => Self {
                repository: field(&json, &["repository", "full_name"]),
                ..Self::default()
            },
            (Provider::GitLab, "Push Hook") => {
                push(&json, field(&json, &["project", "path_with_namespace"]))
            }
            (Provider::GitLab, _) => Self {
                repository: field(&json, &["project", "path_with_namespace"]),
                ..Self::default()
            },
            (Provider::Bitbucket, _) => bitbucket(&json, event_type),
        }
    }
}

/// GitHub, Gitea and GitLab push payloads share `ref`, `before` and `after`.
fn push(json: &Value, repository: String) -> Normalized {
    let git_ref = field(json, &["ref"]);
    let head = field(json, &["after"]);
    let before = field(json, &["before"]);
    let ref_update =
        !repository.is_empty() && !git_ref.is_empty() && is_commit(&head) && is_commit(&before);
    Normalized {
        repository,
        git_ref,
        head,
        ref_update,
    }
}

fn bitbucket(json: &Value, event_type: &str) -> Normalized {
    let project = field(json, &["repository", "project", "key"]);
    let slug = field(json, &["repository", "slug"]);
    let repository = if project.is_empty() || slug.is_empty() {
        field(json, &["repository", "full_name"])
    } else {
        format!("{project}/{slug}")
    };
    if event_type != "repo:refs_changed" {
        return Normalized {
            repository,
            ..Normalized::default()
        };
    }
    let changes = json.get("changes").and_then(Value::as_array);
    let Some([change]) = changes.map(Vec::as_slice) else {
        // Several refs in one event: keep it whole, never coalesce it.
        return Normalized {
            repository,
            ..Normalized::default()
        };
    };
    let git_ref = field(change, &["ref", "id"]);
    let head = field(change, &["toHash"]);
    let before = field(change, &["fromHash"]);
    let ref_update = !repository.is_empty()
        && !git_ref.is_empty()
        && field(change, &["type"]) == "UPDATE"
        && is_commit(&head)
        && is_commit(&before);
    Normalized {
        repository,
        git_ref,
        head,
        ref_update,
    }
}

/// The string at `path`, or empty when missing, not a string, too long or containing control
/// characters.
fn field(json: &Value, path: &[&str]) -> String {
    let mut v = json;
    for p in path {
        match v.get(p) {
            Some(next) => v = next,
            None => return String::new(),
        }
    }
    match v.as_str() {
        Some(s) if s.len() <= MAX_FIELD_LEN && !s.chars().any(char::is_control) => s.to_owned(),
        _ => String::new(),
    }
}

/// A non-zero hex commit id. The all-zero id marks a created or deleted ref.
fn is_commit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b != b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const Z: &str = "0000000000000000000000000000000000000000";

    fn gh(before: &str, after: &str) -> Vec<u8> {
        serde_json::json!({
            "ref": "refs/heads/main", "before": before, "after": after,
            "repository": { "full_name": "o/r" }
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn github_and_gitea_push() {
        for p in [Provider::GitHub, Provider::Gitea] {
            let n = Normalized::from_payload(p, "push", &gh(A, B));
            assert_eq!(
                n,
                Normalized {
                    repository: "o/r".into(),
                    git_ref: "refs/heads/main".into(),
                    head: B.into(),
                    ref_update: true,
                }
            );
            // Created and deleted refs are never coalesced.
            assert!(!Normalized::from_payload(p, "push", &gh(Z, B)).ref_update);
            assert!(!Normalized::from_payload(p, "push", &gh(A, Z)).ref_update);
            let other = Normalized::from_payload(p, "pull_request", &gh(A, B));
            assert_eq!(other.repository, "o/r");
            assert!(other.git_ref.is_empty() && !other.ref_update);
        }
    }

    #[test]
    fn gitlab_push() {
        let body = serde_json::json!({
            "ref": "refs/heads/dev", "before": A, "after": B,
            "project": { "path_with_namespace": "g/sub/p" }
        })
        .to_string();
        let n = Normalized::from_payload(Provider::GitLab, "Push Hook", body.as_bytes());
        assert_eq!(n.repository, "g/sub/p");
        assert_eq!(n.git_ref, "refs/heads/dev");
        assert!(n.ref_update);
        let tag = Normalized::from_payload(Provider::GitLab, "Tag Push Hook", body.as_bytes());
        assert_eq!(tag.repository, "g/sub/p");
        assert!(!tag.ref_update);
    }

    #[test]
    fn bitbucket_shapes() {
        let one = serde_json::json!({
            "repository": { "slug": "r", "project": { "key": "PRJ" } },
            "changes": [ { "ref": { "id": "refs/heads/main" }, "fromHash": A, "toHash": B, "type": "UPDATE" } ]
        })
        .to_string();
        let n = Normalized::from_payload(Provider::Bitbucket, "repo:refs_changed", one.as_bytes());
        assert_eq!(n.repository, "PRJ/r");
        assert_eq!(n.head, B);
        assert!(n.ref_update);

        let two = serde_json::json!({
            "repository": { "slug": "r", "project": { "key": "PRJ" } },
            "changes": [ {}, {} ]
        })
        .to_string();
        let n = Normalized::from_payload(Provider::Bitbucket, "repo:refs_changed", two.as_bytes());
        assert_eq!(n.repository, "PRJ/r");
        assert!(!n.ref_update && n.git_ref.is_empty());

        let cloud = serde_json::json!({ "repository": { "full_name": "ws/r" } }).to_string();
        let n = Normalized::from_payload(Provider::Bitbucket, "repo:push", cloud.as_bytes());
        assert_eq!(n.repository, "ws/r");
        assert!(!n.ref_update);
    }

    #[test]
    fn junk_is_accepted_without_fields() {
        for body in [&b"not json"[..], b"[]", b"{\"repository\": 5}", b""] {
            for p in crate::provider::PROVIDERS {
                assert!(!Normalized::from_payload(p, "push", body).ref_update);
            }
        }
        let long = "x".repeat(MAX_FIELD_LEN + 1);
        let body = serde_json::json!({ "repository": { "full_name": long } }).to_string();
        assert_eq!(
            Normalized::from_payload(Provider::GitHub, "push", body.as_bytes()).repository,
            ""
        );
        let ctl = serde_json::json!({ "repository": { "full_name": "a\nb" } }).to_string();
        assert_eq!(
            Normalized::from_payload(Provider::GitHub, "push", ctl.as_bytes()).repository,
            ""
        );
    }
}
