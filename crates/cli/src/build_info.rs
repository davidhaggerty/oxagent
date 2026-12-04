//! Operator-facing version string: the package version plus the build identity
//! the gateway reports on `/api/v1/info`. Builds between releases differ by
//! commit, not by a version digit, so `--version`, the startup log, and a panic
//! report name the same build the gateway serves.

use std::sync::OnceLock;

/// `0.5.0 (a1b2c3d4e5f6)`, or the bare version when no build identity was
/// stamped (a build that ran without `crates/gateway/build.rs`).
pub fn label() -> &'static str {
    static LABEL: OnceLock<String> = OnceLock::new();
    LABEL
        .get_or_init(|| label_for(env!("CARGO_PKG_VERSION"), gateway::BUILD_ID))
        .as_str()
}

fn label_for(version: &str, build_id: &str) -> String {
    let build_id = build_id.trim();
    if build_id.is_empty() || build_id == "dev" {
        return version.to_string();
    }
    format!("{version} ({build_id})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamped_build_shows_its_identity() {
        assert_eq!(label_for("0.5.0", "a1b2c3d4e5f6"), "0.5.0 (a1b2c3d4e5f6)");
    }

    #[test]
    fn an_unstamped_build_shows_the_bare_version() {
        assert_eq!(label_for("0.5.0", "dev"), "0.5.0");
        assert_eq!(label_for("0.5.0", "   "), "0.5.0");
    }

    #[test]
    fn the_running_label_leads_with_the_package_version() {
        assert!(label().starts_with(env!("CARGO_PKG_VERSION")));
    }
}
