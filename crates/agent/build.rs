//! Build identity for the agent crate: the short git hash the binary was
//! built from, stamped onto every harness snapshot this build writes so a
//! snapshot can be traced to its source. Unavailable when git is missing
//! (tarball builds) — `option_env!` then reads `None` and the snapshot's
//! `code_revision` stays NULL rather than inventing a revision.

use std::process::Command;

fn main() {
    if let Some(hash) = git_short_hash() {
        println!("cargo:rustc-env=OXAGENT_GIT_SHA={hash}");
    }
}

fn git_short_hash() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let hash = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!hash.is_empty()).then_some(hash)
}
