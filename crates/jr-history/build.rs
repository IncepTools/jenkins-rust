//! Records the git commit for `jr.common.v1.InfoService/GetInfo` as `JR_GIT_COMMIT`.
//!
//! Order: the `JR_GIT_COMMIT` environment variable (for builds without `.git`, such as the
//! container image), then `git rev-parse`, then `unknown`. No extra dependency.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=JR_GIT_COMMIT");
    let commit = std::env::var("JR_GIT_COMMIT")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .or_else(git_commit)
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=JR_GIT_COMMIT={}", commit.trim());
}

fn git_commit() -> Option<String> {
    let root = Path::new(&std::env::var("CARGO_MANIFEST_DIR").ok()?).join("../..");
    let git = root.join(".git");
    let head = git.join("HEAD");
    if !head.is_file() {
        return None;
    }
    println!("cargo:rerun-if-changed={}", head.display());
    let text = std::fs::read_to_string(&head).unwrap_or_default();
    if let Some(r) = text.trim().strip_prefix("ref: ") {
        let reference = git.join(r);
        if reference.is_file() {
            println!("cargo:rerun-if-changed={}", reference.display());
        }
    }
    let out = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let commit = String::from_utf8(out.stdout).ok()?;
    let commit = commit.trim();
    (!commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit())).then(|| commit.to_owned())
}
