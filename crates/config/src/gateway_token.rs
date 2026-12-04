//! Gateway auth-token file — the local handoff for a generated token.
//!
//! When a config sets no explicit `[gateway.auth] token`, the gateway mints a
//! random token at boot and persists it (0600, atomic rename) to a file next
//! to the active config. Local clients (CLI, the desktop shell) resolve the
//! token the same way the server published it, so no secret ever ships in a
//! config file. The file is rewritten on every gateway boot — a fresh boot is
//! a fresh token. The write happens only after the port bind succeeds, so a
//! boot that loses the port race to a squatter never clobbers the running
//! gateway's token.

use std::path::{Path, PathBuf};

use shared::error::Result;

/// 32 random bytes hex-encoded — 256 bits, the Jupyter-style local secret.
pub fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The token file sits next to the active config so each config (and each
/// isolated `-c /tmp/...` harness config) gets its own handoff file.
pub fn token_file_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("gateway-token")
}

/// Read the persisted token, if a gateway has booted with one.
pub fn read_token_file(config_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(token_file_path(config_path)).ok()?;
    let token = content.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Persist the boot token: write a sibling temp file with 0600, then rename
/// over the target so readers never observe a partial write.
pub fn write_token_file(config_path: &Path, token: &str) -> Result<()> {
    let target = token_file_path(config_path);
    let temp_path = target.with_extension("token.tmp");
    if let Some(parent) = target.parent() {
        shared::private_fs::ensure_private_dir(parent)?;
    }
    shared::private_fs::write_private(&temp_path, token.as_bytes())?;
    replace_file(&temp_path, &target)?;
    Ok(())
}

/// Rename `temp_path` over `target`. Windows `rename` fails when the
/// destination exists (`ERROR_ALREADY_EXISTS`), so the target is removed
/// first there — the rewrite is a full replacement (see the roundtrip test),
/// not an append, so no reader can observe stale-plus-new content.
fn replace_file(temp_path: &Path, target: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        if let Err(error) = std::fs::remove_file(target) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
    }
    std::fs::rename(temp_path, target)?;
    Ok(())
}

/// Resolve the token a gateway should boot with, before generation:
/// the config's explicit token wins, then the spawner's env handoff
/// (`OXAGENT_GATEWAY_TOKEN` — the desktop shell mints one token per app run
/// so gateway respawns within a run never rotate the secret out from under
/// connected clients). `None` means the caller generates a fresh token.
/// Empty values count as absent.
pub fn resolve_boot_token<'a>(
    explicit: Option<&'a str>,
    env_token: Option<&'a str>,
) -> Option<&'a str> {
    explicit
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .or_else(|| env_token.map(str::trim).filter(|token| !token.is_empty()))
}

/// The pre-generated-token default, now retired. A config still carrying it
/// is treated as having no token (normalized at parse).
pub const RETIRED_SENTINEL: &str = "change-me-in-production";

pub(crate) fn is_sentinel(token: &str) -> bool {
    token == RETIRED_SENTINEL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_long_unique_hex() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn a_relative_config_keeps_the_token_in_the_working_directory() {
        // `gateway start -c config.toml` publishes the token beside the config:
        // the path stays relative rather than resolving somewhere the operator
        // never chose. Accepting its empty parent belongs to
        // `private_fs::ensure_private_dir`, which both secret writers share.
        assert_eq!(
            token_file_path(Path::new("config.toml")),
            Path::new("gateway-token")
        );
        assert_eq!(
            token_file_path(Path::new("/tmp/x/config.toml")),
            Path::new("/tmp/x/gateway-token")
        );
    }

    #[test]
    fn token_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        assert_eq!(read_token_file(&config), None);

        write_token_file(&config, "abc123").unwrap();
        assert_eq!(read_token_file(&config), Some("abc123".to_string()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(token_file_path(&config))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Rewrite is an overwrite, not an append.
        write_token_file(&config, "def456").unwrap();
        assert_eq!(read_token_file(&config), Some("def456".to_string()));
    }
}

#[cfg(test)]
mod boot_resolution_tests {
    use super::*;

    #[test]
    fn boot_token_prefers_explicit_then_env() {
        // Explicit config token beats the spawner's handoff.
        assert_eq!(
            resolve_boot_token(Some("  explicit "), Some("from-env")),
            Some("explicit")
        );
        // Env handoff used only when no explicit token exists.
        assert_eq!(
            resolve_boot_token(None, Some(" from-env ")),
            Some("from-env")
        );
        // Empty values count as absent at either layer.
        assert_eq!(
            resolve_boot_token(Some("  "), Some("from-env")),
            Some("from-env")
        );
        assert_eq!(
            resolve_boot_token(Some("explicit"), Some("  ")),
            Some("explicit")
        );
        // Neither → caller generates.
        assert_eq!(resolve_boot_token(None, None), None);
    }
}
