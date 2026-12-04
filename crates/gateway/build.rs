//! Build identity for the gateway. `OXAGENT_BUILD_ID` rides `/api/v1/info` as
//! the `build` field so same-version content skew (a `0.4.0` binary from three
//! weeks of commits ago) is detectable by the desktop manager and visible to
//! operators. Prefer the short git hash of the source the binary was built
//! from; fall back to a unix-epoch stamp when git is unavailable (tarball /
//! exported-tree builds).
//!
//! The web-UI probe below emits `rerun-if-changed` paths, which disables
//! cargo's default "any package file changed" rerun rule this file relied on —
//! so the package root is re-declared explicitly to keep the build id
//! refreshing with real source edits, alongside the frontend `dist/` that
//! feeds the embed.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let build_id = git_short_hash().unwrap_or_else(epoch_stamp);
    println!("cargo:rustc-env=OXAGENT_BUILD_ID={build_id}");
    watch_checkout();

    // Compile-time probe for the embedded web UI. The frontend's browser
    // build (`npm run web:build` in apps/oxagent-desktop-tauri) emits `dist/`;
    // when it exists at gateway-compile time, `web_ui_embedded` is set and
    // `web_ui.rs` embeds the directory into the binary. A plain `cargo build`
    // in a checkout without a frontend build stays green — the UI routes 404 —
    // so the else branch warns: cargo check/test must not need a frontend, but
    // nobody should learn from a 404 that their release has no interface.
    // index.html is the marker: a half-written dist (build interrupted) must
    // not embed; every hashed asset under dist/ rides along with it.
    println!("cargo:rustc-check-cfg=cfg(web_ui_embedded)");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest_dir.join("../../apps/oxagent-desktop-tauri/dist");
    if dist.join("index.html").exists() {
        println!("cargo:rustc-cfg=web_ui_embedded");
    } else {
        println!(
            "cargo:warning=no apps/oxagent-desktop-tauri/dist/index.html at \
             gateway-compile time: this binary embeds no web UI and the gateway's \
             browser routes will 404. Run `npm run web:build` in \
             apps/oxagent-desktop-tauri before building a release."
        );
    }
    println!("cargo:rerun-if-changed=.");
    println!("cargo:rerun-if-changed={}", dist.display());
}

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn git_short_hash() -> Option<String> {
    git_output(&["rev-parse", "--short=12", "HEAD"])
}

/// `--version` names the commit the binary was built from, so a commit that
/// touches no file in this package must still refresh the id: the reflog gains
/// an entry per commit and `HEAD` moves on a branch switch. Both are paths
/// cargo polls. A build without them reports the epoch stamp instead, since it
/// has no commit to name.
fn watch_checkout() {
    let Some(git_dir) = git_output(&["rev-parse", "--absolute-git-dir"]) else {
        return;
    };
    for name in ["logs/HEAD", "HEAD"] {
        let path = PathBuf::from(&git_dir).join(name);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn epoch_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("t{secs}")
}
