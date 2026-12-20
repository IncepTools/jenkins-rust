//! Reads the repository, ref, head commit, kind of ref change and repository URLs out of a
//! webhook payload.
//!
//! Normalisation never rejects a webhook: a payload that is not JSON, or an event type this
//! module does not know, still goes into the queue unchanged, just without a repository or
//! ref, and it is never coalesced. The fields are used for coalescing, per-repository rate
//! limits and the status page, and are sent with each event: in Forward mode the adapter
//! forwards the original payload; in Native mode an SCM event factory builds the Jenkins
//! event from these fields.
//!
//! | Provider | Push event | Repository | Ref | Head | Before |
//! |---|---|---|---|---|---|
//! | GitHub, Gitea | `push` | `repository.full_name` | `ref` | `after` | `before` |
//! | GitLab | `Push Hook` | `project.path_with_namespace` | `ref` | `after` | `before` |
//! | Bitbucket Data Center | `repo:refs_changed` (one change only) | `repository.project.key` + `/` + `repository.slug` | `changes[0].ref.id` | `changes[0].toHash` | `changes[0].fromHash` |
//! | Bitbucket Cloud | `repo:push` | `repository.full_name` | not read | not read | not read |
//!
//! Ref change: for GitHub, Gitea and GitLab an all-zero `before` is a created ref, an all-zero
//! `after` a deleted one, two commits an update. For Bitbucket Data Center `changes[0].type`
//! `ADD`, `UPDATE` or `DELETE` decides, with the commit on the side that must exist.
//!
//! | Provider | Repository URLs (web, HTTPS clone, SSH clone) |
//! |---|---|
//! | GitHub, Gitea | `repository.html_url`, `repository.clone_url`, `repository.ssh_url` |
//! | GitLab | `project.web_url`, `project.git_http_url`, `project.git_ssh_url` |
//! | Bitbucket | `repository.links.html.href`, then each `href` in `repository.links.self` and `repository.links.clone` |
//!
//! Field names follow each provider's public payload documentation and the payloads sent by
//! `jr-bench-driver`; recorded deliveries for every provider are still to be added as fixtures.

use serde_json::Value;

use crate::Provider;

/// Longest repository, ref, commit or URL string kept; longer values are treated as missing (R4).
const MAX_FIELD_LEN: usize = 1024;

/// Most repository URLs kept per webhook (R4).
pub const MAX_REPOSITORY_URLS: usize = 8;

/// How a push changed its ref.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RefChange {
    /// Not a push, or a push whose change could not be read.
    #[default]
    Unknown,
    /// The ref was created.
    Created,
    /// The ref existed and now points at another commit.
    Updated,
    /// The ref was deleted.
    Deleted,
}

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
    /// How the push changed `git_ref`; [`RefChange::Unknown`] for other events.
    pub ref_change: RefChange,
    /// The repository's URLs in the payload: web page, HTTPS clone, SSH clone (at most
    /// [`MAX_REPOSITORY_URLS`], no repeats, missing ones left out).
    pub repository_urls: Vec<String>,
}

impl Normalized {
    /// Reads `body` as sent by `provider` with event type `event_type`. CPU work proportional
    /// to the body size: call it from `spawn_blocking` for large bodies.
    pub fn from_payload(provider: Provider, event_type: &str, body: &[u8]) -> Self {
        let Ok(json) = serde_json::from_slice::<Value>(body) else {
            return Self::default();
        };
        let mut n = match (provider, event_type) {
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
        };
        n.repository_urls = repository_urls(provider, &json);
        n
    }
}

/// The repository URLs of [`Normalized::repository_urls`], in order, without repeats.
fn repository_urls(provider: Provider, json: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    let mut add = |u: String| {
        if !u.is_empty() && urls.len() < MAX_REPOSITORY_URLS && !urls.contains(&u) {
            urls.push(u);
        }
    };
    match provider {
        Provider::GitHub | Provider::Gitea => {
            for key in ["html_url", "clone_url", "ssh_url"] {
                add(field(json, &["repository", key]));
            }
        }
        Provider::GitLab => {
            for key in ["web_url", "git_http_url", "git_ssh_url"] {
                add(field(json, &["project", key]));
            }
        }
        Provider::Bitbucket => {
            add(field(json, &["repository", "links", "html", "href"]));
            let links = json.get("repository").and_then(|r| r.get("links"));
            for kind in ["self", "clone"] {
                let list = links.and_then(|l| l.get(kind)).and_then(Value::as_array);
                // Bounded: at most MAX_REPOSITORY_URLS entries are looked at per list.
                for link in list.into_iter().flatten().take(MAX_REPOSITORY_URLS) {
                    add(field(link, &["href"]));
                }
            }
        }
    }
    urls
}

/// GitHub, Gitea and GitLab push payloads share `ref`, `before` and `after`.
fn push(json: &Value, repository: String) -> Normalized {
    let git_ref = field(json, &["ref"]);
    let head = field(json, &["after"]);
    let before = field(json, &["before"]);
    let ref_change = if repository.is_empty() || git_ref.is_empty() {
        RefChange::Unknown
    } else if is_commit(&before) && is_commit(&head) {
        RefChange::Updated
    } else if is_zero(&before) && is_commit(&head) {
        RefChange::Created
    } else if is_commit(&before) && is_zero(&head) {
        RefChange::Deleted
    } else {
        RefChange::Unknown
    };
    Normalized {
        repository,
        git_ref,
        head,
        ref_update: ref_change == RefChange::Updated,
        ref_change,
        repository_urls: Vec::new(),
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
    let ref_change = if repository.is_empty() || git_ref.is_empty() {
        RefChange::Unknown
    } else {
        match field(change, &["type"]).as_str() {
            "UPDATE" if is_commit(&head) && is_commit(&before) => RefChange::Updated,
            "ADD" if is_commit(&head) => RefChange::Created,
            "DELETE" if is_commit(&before) => RefChange::Deleted,
            _ => RefChange::Unknown,
        }
    };
    Normalized {
        repository,
        git_ref,
        head,
        ref_update: ref_change == RefChange::Updated,
        ref_change,
        repository_urls: Vec::new(),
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

/// The all-zero commit id that marks the missing side of a created or deleted ref.
fn is_zero(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b'0')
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
                    ref_change: RefChange::Updated,
                    repository_urls: Vec::new(),
                }
            );
            // Created and deleted refs are never coalesced.
            let created = Normalized::from_payload(p, "push", &gh(Z, B));
            assert!(!created.ref_update);
            assert_eq!(created.ref_change, RefChange::Created);
            let deleted = Normalized::from_payload(p, "push", &gh(A, Z));
            assert!(!deleted.ref_update);
            assert_eq!(deleted.ref_change, RefChange::Deleted);
            // Neither side a commit, or a missing side: unknown.
            assert_eq!(
                Normalized::from_payload(p, "push", &gh(Z, Z)).ref_change,
                RefChange::Unknown
            );
            assert_eq!(
                Normalized::from_payload(p, "push", &gh("", B)).ref_change,
                RefChange::Unknown
            );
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
        assert_eq!(n.ref_change, RefChange::Updated);
        let tag = Normalized::from_payload(Provider::GitLab, "Tag Push Hook", body.as_bytes());
        assert_eq!(tag.repository, "g/sub/p");
        assert!(!tag.ref_update);
        assert_eq!(tag.ref_change, RefChange::Unknown);
    }

    #[test]
    fn push_without_repository_or_ref_has_no_ref_change() {
        let no_ref = serde_json::json!({
            "before": A, "after": B, "repository": { "full_name": "o/r" }
        })
        .to_string();
        let n = Normalized::from_payload(Provider::GitHub, "push", no_ref.as_bytes());
        assert_eq!(n.ref_change, RefChange::Unknown);
        let no_repo =
            serde_json::json!({ "ref": "refs/heads/x", "before": A, "after": B }).to_string();
        let n = Normalized::from_payload(Provider::GitHub, "push", no_repo.as_bytes());
        assert_eq!(n.ref_change, RefChange::Unknown);
    }

    #[test]
    fn repository_urls_per_provider() {
        let gh = serde_json::json!({
            "repository": {
                "full_name": "o/r",
                "html_url": "https://scm.example.invalid/o/r",
                "clone_url": "https://scm.example.invalid/o/r.git",
                "ssh_url": "git@scm.example.invalid:o/r.git"
            }
        })
        .to_string();
        for p in [Provider::GitHub, Provider::Gitea] {
            let n = Normalized::from_payload(p, "pull_request", gh.as_bytes());
            assert_eq!(
                n.repository_urls,
                [
                    "https://scm.example.invalid/o/r",
                    "https://scm.example.invalid/o/r.git",
                    "git@scm.example.invalid:o/r.git"
                ]
            );
        }

        let gl = serde_json::json!({
            "project": {
                "path_with_namespace": "g/p",
                "web_url": "https://gl.example.invalid/g/p",
                "git_http_url": "https://gl.example.invalid/g/p.git",
                "git_ssh_url": "git@gl.example.invalid:g/p.git"
            }
        })
        .to_string();
        let n = Normalized::from_payload(Provider::GitLab, "Push Hook", gl.as_bytes());
        assert_eq!(n.repository_urls.len(), 3);
        assert_eq!(n.repository_urls[0], "https://gl.example.invalid/g/p");

        // Bitbucket: html link, then self and clone links; repeats dropped; bounded.
        let many: Vec<_> = (0..20)
            .map(|i| serde_json::json!({ "href": format!("https://bb.example.invalid/{i}") }))
            .collect();
        let bb = serde_json::json!({
            "repository": {
                "slug": "r", "project": { "key": "PRJ" },
                "links": {
                    "html": { "href": "https://bb.example.invalid/0" },
                    "self": [ { "href": "https://bb.example.invalid/0" }, { "name": "no href" } ],
                    "clone": many
                }
            }
        })
        .to_string();
        let n = Normalized::from_payload(Provider::Bitbucket, "repo:refs_changed", bb.as_bytes());
        assert_eq!(n.repository_urls.len(), MAX_REPOSITORY_URLS);
        assert_eq!(n.repository_urls[0], "https://bb.example.invalid/0");
        assert_eq!(n.repository_urls[1], "https://bb.example.invalid/1");

        // Not strings, control characters, too long: left out.
        let junk = serde_json::json!({
            "repository": {
                "html_url": 5,
                "clone_url": "https://x.example.invalid/\nr",
                "ssh_url": "x".repeat(MAX_FIELD_LEN + 1)
            }
        })
        .to_string();
        let n = Normalized::from_payload(Provider::GitHub, "push", junk.as_bytes());
        assert!(n.repository_urls.is_empty(), "{:?}", n.repository_urls);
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
        assert_eq!(n.ref_change, RefChange::Updated);

        let change = |kind: &str, from: &str, to: &str| {
            let body = serde_json::json!({
                "repository": { "slug": "r", "project": { "key": "PRJ" } },
                "changes": [ { "ref": { "id": "refs/heads/x" }, "fromHash": from, "toHash": to, "type": kind } ]
            })
            .to_string();
            Normalized::from_payload(Provider::Bitbucket, "repo:refs_changed", body.as_bytes())
        };
        let added = change("ADD", Z, B);
        assert_eq!(added.ref_change, RefChange::Created);
        assert!(!added.ref_update);
        let removed = change("DELETE", A, Z);
        assert_eq!(removed.ref_change, RefChange::Deleted);
        assert!(!removed.ref_update);
        assert_eq!(change("UPDATE", Z, B).ref_change, RefChange::Unknown);
        assert_eq!(change("ADD", A, Z).ref_change, RefChange::Unknown);
        assert_eq!(change("MERGE", A, B).ref_change, RefChange::Unknown);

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
