fn main() {
    // Build identity shared with the bundled gateway binary (same checkout,
    // same emitter as crates/gateway/build.rs): the manager compares the
    // gateway's reported `build` beside `version` so a same-version stale
    // gateway is restarted, not adopted.
    let build_id = git_short_hash().unwrap_or_else(epoch_stamp);
    println!("cargo:rustc-env=OXAGENT_BUILD_ID={build_id}");
    tauri_build::build();
}

fn git_short_hash() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let hash = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if hash.is_empty() {
        None
    } else {
        Some(hash)
    }
}

fn epoch_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("t{secs}")
}
