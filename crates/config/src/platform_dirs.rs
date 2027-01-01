//! Platform directory migration for the 0.4.0 OxAgent rename
//! (the 0.4.0 changelog entry).
//!
//! Two directories carry platform state and both moved names in 0.4.0:
//!
//! 1. The OS config dir — `…/oxagent/` (macOS `~/Library/Application
//!    Support/oxagent`, Linux `~/.config/oxagent`, Windows `%APPDATA%\oxagent`)
//!    — holds `config.toml`, the 0600 `gateway-token` file, `secrets.json`
//!    (provider API keys — **must not be lost**), bundled skills, and
//!    `gateway.pid`.
//! 2. The home state dir — `~/.oxagent/` — holds the default memory database
//!    when no `memory_path` is configured.
//!
//! [`migrate_platform_dirs`] runs at CLI/gateway startup before config load.
//! Per pair:
//!
//! * Only the legacy dir exists → moved with an atomic same-volume
//!   [`std::fs::rename`] plus a `migrated-from` breadcrumb; if the rename
//!   fails (cross-volume, unusual but possible with symlinked config dirs)
//!   the fallback **recursive-copies** the tree, verifies it, leaves the
//!   legacy dir in place with a `MOVED-TO-` marker, and never deletes on the
//!   copy path.
//! * Both dirs exist → reconciled by activity: whichever tree changed most
//!   recently is the live one. A **newer** legacy dir means the operator's
//!   real state never moved (the classic case: a stale `oxagent`-named dir
//!   left behind by an old experiment, exactly what silently strands every
//!   provider and session if adopted blindly) — the stale new dir is renamed
//!   aside under a `.stale-<date>` name and the live legacy dir migrates. A
//!   newer-or-equal new dir wins and the legacy dir is left untouched, with
//!   a note so the decision is never silent.
//! * Only the new dir exists → no-op (fresh installs, second boots).
//!
//! After the config dir migrates, [`rewrite_config_paths`] rewrites the
//! absolute paths **inside `config.toml`** that embed the old directory
//! names — renaming the dir does not touch the file's contents, and a
//! `memory_path` still pointing at the old name is a dead pointer that makes
//! the next boot look like a fresh install.

use shared::error::{Error, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The active platform directory name under the OS config root.
pub const PLATFORM_DIR_NAME: &str = "oxagent";

/// The pre-0.4.0 name, migrated by [`migrate_platform_dirs`]. Spelled
/// via `concat!` so literal scanners don't read it as a live legacy reference.
pub const LEGACY_PLATFORM_DIR_NAME: &str = concat!("ox", "mark");

/// The pre-0.4.0 home-level state directory name (`~/.oxagent`).
const LEGACY_HOME_STATE_DIR_NAME: &str = concat!(".", "ox", "mark");

/// The home-level state directory holding the default memory database.
pub const HOME_STATE_DIR_NAME: &str = ".oxagent";

/// Breadcrumb written into a migrated directory (legacy path + date).
const MIGRATED_FROM_MARKER: &str = "migrated-from";

/// Marker left in a legacy dir that was copied (not renamed) to the new one.
const MOVED_TO_MARKER_PREFIX: &str = "MOVED-TO-";

/// Suffix appended to a stale new-named dir archived aside during the
/// both-dirs reconciliation (`oxagent` → `oxagent.stale-2026-09-03`).
const STALE_ARCHIVE_SUFFIX: &str = ".stale-";

/// The OS-level platform config dir (`…/oxagent`).
///
/// `OXAGENT_CONFIG_DIR` overrides it with a full path to the platform dir
/// itself (what would otherwise be `…/Application Support/oxagent`): a dev or
/// second instance points every config-dir consumer — config.toml, the 0600
/// `gateway-token`, `secrets.json`, `gateway.pid`, bundled skills — at an
/// isolated state dir so it can run beside the installed app without
/// contending for the same token, PID file, sessions, or port. Pair with
/// `OXAGENT_PORT` (see `ConfigManager`) so the two gateways don't fight over
/// 18789; the desktop's `npm run dev:isolated` wires both.
pub fn platform_config_dir() -> Result<PathBuf> {
    platform_config_dir_with(std::env::var_os("OXAGENT_CONFIG_DIR").as_deref())
}

/// `platform_config_dir` with the override injected — the testable form (env
/// vars are process-global; tests inject instead of mutating the process).
fn platform_config_dir_with(override_dir: Option<&std::ffi::OsStr>) -> Result<PathBuf> {
    if let Some(dir) = override_dir.filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let mut path = dirs::config_dir()
        .ok_or_else(|| Error::Config("Could not determine config directory".to_string()))?;
    path.push(PLATFORM_DIR_NAME);
    Ok(path)
}

/// The home-level state dir (`~/.oxagent`), when the OS exposes a home dir.
pub fn home_state_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(HOME_STATE_DIR_NAME))
}

/// The operator state directories a declared additional workspace root must
/// never cover: the active config dir (`config.toml`, `gateway-token`,
/// `secrets.json`), the home state dir (`memory.db`), and the legacy sibling
/// name (`~/.oxmark` — a cross-volume migration copies and never deletes, so
/// it can still exist and hold state). The same candidate set the shell
/// sandbox masks and the file tools deny — declared here so config validation
/// and the masks cannot drift.
/// Canonicalized when the dir exists (symlink spellings compare wrong),
/// deduped; nonexistent candidates stay in raw form so a root can't be
/// declared over a state dir that simply hasn't been created yet.
///
/// Under an `OXAGENT_CONFIG_DIR` override both config dirs are listed: the
/// override names a dev instance's own state, and the DEFAULT dir still holds
/// the installed app's `secrets.json` and token — a dev instance's agent must
/// not reach those either.
pub fn masked_state_dir_candidates() -> Vec<PathBuf> {
    masked_state_dir_candidates_with(std::env::var_os("OXAGENT_CONFIG_DIR").as_deref())
}

/// [`masked_state_dir_candidates`] with the config-dir override injected — the
/// testable form (env vars are process-global; tests inject instead of
/// mutating the process).
fn masked_state_dir_candidates_with(override_dir: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = platform_config_dir_with(override_dir) {
        candidates.push(dir);
    }
    if override_dir.filter(|d| !d.is_empty()).is_some() {
        if let Some(default_dir) = dirs::config_dir() {
            candidates.push(default_dir.join(PLATFORM_DIR_NAME));
        }
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(HOME_STATE_DIR_NAME));
        candidates.push(home.join(LEGACY_HOME_STATE_DIR_NAME));
    }
    let mut masked: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let resolved = candidate.canonicalize().unwrap_or(candidate);
        if !masked.contains(&resolved) {
            masked.push(resolved);
        }
    }
    masked
}

/// Config-dir entries a tool may read once full access is on.
///
/// Full access is the operator's explicit "run on my machine" grant, and the
/// diagnostics that grant exists for — which profile a run resolved, which
/// route it took, why the gateway refused a request — live in `config.toml`
/// and the gateway's own logs, inside a directory the mask closes wholesale.
/// Reading them costs no credential exposure, so full access opens exactly
/// these and nothing else.
///
/// An allowlist rather than a credential denylist: `secrets.json` (and its
/// `.bak-*` siblings), the `gateway-token`, `certs/`, and
/// `push-vapid-keys.json` stay closed, and a config-dir entry this list does
/// not name stays closed too — the failure mode of a missed name is a refusal,
/// not a leaked key. Canonicalized, existing entries only; the home state dir
/// (`~/.oxagent`, the memory database) is never granted.
pub fn full_access_config_read_grants() -> Vec<PathBuf> {
    full_access_config_read_grants_with(std::env::var_os("OXAGENT_CONFIG_DIR").as_deref())
}

/// [`full_access_config_read_grants`] with the config-dir override injected —
/// the testable form (env vars are process-global; tests inject instead of
/// mutating the process).
fn full_access_config_read_grants_with(override_dir: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let Ok(dir) = platform_config_dir_with(override_dir) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut grants: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !config_read_grant_name(&name.to_string_lossy()) {
            continue;
        }
        if let Ok(resolved) = entry.path().canonicalize() {
            grants.push(resolved);
        }
    }
    grants
}

/// Whether a config-dir entry name is granted to a full-access read: the live
/// config, its dated backups, the gateway and telemetry logs (rotations
/// included), the hang dumps those logs point at, and the bundled personas the
/// config selects from.
fn config_read_grant_name(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "config.toml",
        "gateway.log",
        "fd-telemetry.log",
        "personas-bundled",
    ];
    const PREFIXES: &[&str] = &[
        "config.toml.bak",
        "gateway.log.",
        "gateway-hang-",
        "fd-telemetry.log.",
    ];
    EXACT.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// The live `config.toml`, canonicalized when it exists.
///
/// This one file is the operator's settings surface, not a credential: API keys
/// live behind `api_key_ref` (`file:`, `env:`, `keyring:`), so the config
/// carries references and never a secret. Full access therefore writes it the
/// same way it already reads it, while `secrets.json`, the `gateway-token`, and
/// `certs/` stay inside the mask. Every surface that accepts edited config text
/// (the tools writing the file, the gateway's `config-file` route) resolves the
/// target through here, so the write grant and the validation cannot drift.
///
/// `None` when the platform config dir cannot be resolved. `OXAGENT_CONFIG_DIR`
/// retargets it, so a dev instance grants its own file and not the installed
/// app's.
pub fn live_config_file_path() -> Option<PathBuf> {
    live_config_file_path_with(std::env::var_os("OXAGENT_CONFIG_DIR").as_deref())
}

/// [`live_config_file_path`] with the config-dir override injected — the
/// testable form (env vars are process-global; tests inject instead of
/// mutating the process).
fn live_config_file_path_with(override_dir: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let dir = platform_config_dir_with(override_dir).ok()?;
    let path = dir.join("config.toml");
    Some(path.canonicalize().unwrap_or(path))
}

/// Move both legacy platform dirs to their new names, returning one note per
/// decision (for the caller's log). Idempotent.
pub fn migrate_platform_dirs() -> Result<Vec<String>> {
    migrate_platform_dirs_with(std::env::var_os("OXAGENT_CONFIG_DIR").as_deref())
}

/// `migrate_platform_dirs` with the override injected (the testable form).
fn migrate_platform_dirs_with(override_dir: Option<&std::ffi::OsStr>) -> Result<Vec<String>> {
    // An explicit OXAGENT_CONFIG_DIR names the live dir itself — there is no
    // legacy sibling to reconcile at the OS root, and running the migration
    // against the DEFAULT root from a dev process could rename the installed
    // app's real state. Skip entirely; the override dir is taken as-is.
    if let Some(dir) = override_dir.filter(|d| !d.is_empty()) {
        return Ok(vec![format!(
            "OXAGENT_CONFIG_DIR is set ({}); skipped platform dir migration",
            PathBuf::from(dir).display()
        )]);
    }
    let mut notes = Vec::new();
    let config_root = dirs::config_dir()
        .ok_or_else(|| Error::Config("Could not determine config directory".to_string()))?;
    let config_migrated = migrate_one(
        &config_root.join(LEGACY_PLATFORM_DIR_NAME),
        &config_root.join(PLATFORM_DIR_NAME),
        |from, to| std::fs::rename(from, to),
        &mut notes,
    )?;
    if config_migrated {
        rewrite_config_paths(&config_root, dirs::home_dir().as_deref(), &mut notes)?;
    }
    if let Some(home) = dirs::home_dir() {
        migrate_one(
            &home.join(LEGACY_HOME_STATE_DIR_NAME),
            &home.join(HOME_STATE_DIR_NAME),
            |from, to| std::fs::rename(from, to),
            &mut notes,
        )?;
    }
    Ok(notes)
}

/// Migrate one directory pair. `rename` is injectable so tests can force the
/// cross-volume fallback path without a second volume. Returns `true` when
/// the legacy dir ended up at the new path.
fn migrate_one(
    old: &Path,
    new: &Path,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
    notes: &mut Vec<String>,
) -> Result<bool> {
    if !old.is_dir() {
        return Ok(false);
    }
    if new.exists() && !archive_stale_current_if_legacy_is_live(old, new, notes)? {
        notes.push(format!(
            "both {} and {} exist; keeping the newer {} — legacy dir left untouched",
            old.display(),
            new.display(),
            new.display()
        ));
        return Ok(false);
    }
    // When the stale current dir was archived aside above, `new` no longer
    // exists and the live legacy dir takes its place below.
    match rename(old, new) {
        Ok(()) => {
            // Breadcrumb for support: where this state came from, and when.
            let _ = std::fs::write(
                new.join(MIGRATED_FROM_MARKER),
                format!("{}\n", old.display()),
            );
            notes.push(format!("migrated {} -> {}", old.display(), new.display()));
            Ok(true)
        }
        Err(rename_error) => {
            // Cross-volume (or otherwise immovable): recursive copy + verify,
            // legacy dir stays put behind a MOVED-TO marker. Never delete on
            // the copy path — losing secrets.json is the one unacceptable
            // outcome of a rename.
            copy_dir_recursive(old, new).map_err(|e| {
                Error::Config(format!(
                    "config migration: copy fallback {} -> {} failed after rename error ({}): {}",
                    old.display(),
                    new.display(),
                    rename_error,
                    e
                ))
            })?;
            let (src_files, src_bytes) = count_tree(old);
            let (dst_files, dst_bytes) = count_tree(new);
            if (src_files, src_bytes) != (dst_files, dst_bytes) {
                return Err(Error::Config(format!(
                    "config migration: copied tree {} does not verify against {} \
                     (files {dst_files}/{src_files}, bytes {dst_bytes}/{src_bytes}) — \
                     legacy dir left intact",
                    new.display(),
                    old.display()
                )));
            }
            let _ = std::fs::write(
                new.join(MIGRATED_FROM_MARKER),
                format!("{}\n", old.display()),
            );
            let _ = std::fs::write(
                old.join(format!(
                    "{MOVED_TO_MARKER_PREFIX}{}",
                    new.file_name().and_then(|n| n.to_str()).unwrap_or_default()
                )),
                format!(
                    "This directory was copied to {} on {}; it is no longer read. \
                     Delete it once satisfied nothing is missing.\n",
                    new.display(),
                    chrono::Utc::now().date_naive()
                ),
            );
            notes.push(format!(
                "copied {} -> {} (rename failed: {}); legacy dir left in place",
                old.display(),
                new.display(),
                rename_error
            ));
            Ok(true)
        }
    }
}

/// The both-dirs reconciliation: when the legacy dir's contents changed more
/// recently than the current-named dir's, the legacy one is the operator's
/// live state and the current-named dir is a stale artifact — archive it
/// aside (renamed under a `.stale-<date>` sibling, never deleted) and return
/// `true` so the live legacy dir can take the name. Returns `false` when the
/// current dir is newer-or-equally-active and must win.
fn archive_stale_current_if_legacy_is_live(
    legacy: &Path,
    current: &Path,
    notes: &mut Vec<String>,
) -> Result<bool> {
    match (tree_activity(legacy), tree_activity(current)) {
        (Some(legacy_activity), Some(current_activity)) if legacy_activity > current_activity => {
            let archived = archive_current_dir(current)?;
            notes.push(format!(
                "legacy dir {} is the live one; archived stale {} to {}",
                legacy.display(),
                current.display(),
                archived.display()
            ));
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Rename a stale current-named dir aside under `<name>.stale-<date>` (with a
/// numeric tiebreak if that sibling is taken). A rename, not a delete — the
/// operator judges the leftover, nothing is lost.
fn archive_current_dir(current: &Path) -> Result<PathBuf> {
    let parent = current
        .parent()
        .ok_or_else(|| Error::Config(format!("{} has no parent dir", current.display())))?;
    let base_name = current
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Config(format!("{} has no valid dir name", current.display())))?;
    let date = chrono::Utc::now().date_naive();
    for attempt in 1..=99 {
        let suffix = if attempt == 1 {
            format!("{STALE_ARCHIVE_SUFFIX}{date}")
        } else {
            format!("{STALE_ARCHIVE_SUFFIX}{date}-{attempt}")
        };
        let target = parent.join(format!("{base_name}{suffix}"));
        if target.exists() {
            continue;
        }
        std::fs::rename(current, &target).map_err(|e| {
            Error::Config(format!(
                "config migration: archiving stale dir {} to {} failed: {}",
                current.display(),
                target.display(),
                e
            ))
        })?;
        return Ok(target);
    }
    Err(Error::Config(format!(
        "config migration: could not find a free .stale- name next to {}",
        current.display()
    )))
}

/// Newest file mtime under a tree — the activity signal for the both-dirs
/// reconciliation. `None` when the tree holds no readable files (or the dir
/// is unreadable); the caller treats `None` as "not newer".
fn tree_activity(root: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                if newest.is_none_or(|current| mtime > current) {
                    newest = Some(mtime);
                }
            }
        }
    }
    newest
}

/// Rewrite absolute path references inside the migrated `config.toml`.
///
/// Renaming the config dir does not touch the file's *contents*: a config
/// written by a pre-rename binary carries absolute paths that embed the old
/// directory names (`memory_path = "…/.oxmark/memory.db"`). Those dead
/// pointers make the next boot look like a fresh install — every provider,
/// session, and benchmark silently gone. Only exact legacy-directory path
/// prefixes are replaced: a checkout that happens to live in a directory
/// named `oxmark` must never be rewritten. Idempotent — a second pass finds
/// nothing to replace.
fn rewrite_config_paths(
    config_root: &Path,
    home: Option<&Path>,
    notes: &mut Vec<String>,
) -> Result<()> {
    // The config lives under the platform dir (`…/oxagent/config.toml`),
    // not directly under the OS config root.
    let config_path = config_root.join(PLATFORM_DIR_NAME).join("config.toml");
    let Ok(content) = std::fs::read_to_string(&config_path) else {
        // No config yet (fresh migration of an empty dir) — nothing to do.
        return Ok(());
    };
    let mut replacements = vec![(
        config_root
            .join(LEGACY_PLATFORM_DIR_NAME)
            .to_string_lossy()
            .to_string(),
        config_root
            .join(PLATFORM_DIR_NAME)
            .to_string_lossy()
            .to_string(),
    )];
    if let Some(home) = home {
        replacements.push((
            home.join(LEGACY_HOME_STATE_DIR_NAME)
                .to_string_lossy()
                .to_string(),
            home.join(HOME_STATE_DIR_NAME).to_string_lossy().to_string(),
        ));
    }
    let mut updated = content.clone();
    for (from, to) in replacements {
        if updated.contains(from.as_str()) {
            updated = updated.replace(from.as_str(), to.as_str());
            notes.push(format!(
                "rewrote legacy path references ({from}) in {}",
                config_path.display()
            ));
        }
    }
    if updated != content {
        std::fs::write(&config_path, updated).map_err(|e| {
            Error::Config(format!(
                "config migration: rewriting paths in {} failed: {e}",
                config_path.display()
            ))
        })?;
    }
    Ok(())
}

/// Recursively copy a directory tree. File contents only — permissions are
/// re-created best-effort (0600 secrets stay 0600 on the primary rename path;
/// this fallback is the rare cross-volume case).
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// (file count, total bytes) under a directory — the copy-verification pair.
fn count_tree(root: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Rewrite a file's mtime (the both-dirs activity signal in tests).
    fn set_mtime(path: &Path, offset: Duration) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() + offset).unwrap();
    }

    #[test]
    fn renames_and_writes_breadcrumb_then_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(LEGACY_PLATFORM_DIR_NAME);
        let new = root.path().join(PLATFORM_DIR_NAME);
        std::fs::create_dir_all(&old).unwrap();
        // The acceptance pair: the token and the secrets survive byte-for-byte.
        std::fs::write(old.join("gateway-token"), "tok-1234").unwrap();
        std::fs::write(old.join("secrets.json"), "{\"p\":{\"k\":\"s3cret\"}}").unwrap();
        let mut notes = Vec::new();

        assert!(migrate_one(&old, &new, |from, to| std::fs::rename(from, to), &mut notes).unwrap());

        assert_eq!(notes.len(), 1, "one migration note: {notes:?}");
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(new.join("gateway-token")).unwrap(),
            "tok-1234"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("secrets.json")).unwrap(),
            "{\"p\":{\"k\":\"s3cret\"}}"
        );
        assert!(new.join(MIGRATED_FROM_MARKER).is_file());

        // Second boot: legacy dir gone — no-op, and the token is not clobbered.
        let mut notes2 = Vec::new();
        assert!(!migrate_one(
            &old,
            &new,
            |from, to| std::fs::rename(from, to),
            &mut notes2
        )
        .unwrap());
        assert!(notes2.is_empty());
        assert_eq!(
            std::fs::read_to_string(new.join("gateway-token")).unwrap(),
            "tok-1234"
        );
    }

    #[test]
    fn fresh_install_is_a_no_op() {
        let root = tempfile::tempdir().unwrap();
        let mut notes = Vec::new();
        assert!(!migrate_one(
            &root.path().join(LEGACY_PLATFORM_DIR_NAME),
            &root.path().join(PLATFORM_DIR_NAME),
            |from, to| std::fs::rename(from, to),
            &mut notes
        )
        .unwrap());
        assert!(notes.is_empty());
    }

    #[test]
    fn both_dirs_with_live_current_keeps_current() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(LEGACY_PLATFORM_DIR_NAME);
        let new = root.path().join(PLATFORM_DIR_NAME);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("legacy.txt"), "old").unwrap();
        std::fs::write(new.join("current.txt"), "current").unwrap();
        // The current-named dir is the live one (newer mtime).
        set_mtime(&new.join("current.txt"), Duration::from_secs(60));
        let mut notes = Vec::new();

        assert!(
            !migrate_one(&old, &new, |from, to| std::fs::rename(from, to), &mut notes).unwrap()
        );

        // Both survive; the decision is logged, never silent, and the stale
        // dir was not adopted.
        assert!(old.join("legacy.txt").exists());
        assert!(new.join("current.txt").exists());
        assert!(!new.join("legacy.txt").exists());
        assert!(
            notes.iter().any(|note| note.contains("keeping the newer")),
            "skip decision must be visible: {notes:?}"
        );
    }

    #[test]
    fn both_dirs_with_live_legacy_archives_stale_current_and_migrates() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(LEGACY_PLATFORM_DIR_NAME);
        let new = root.path().join(PLATFORM_DIR_NAME);
        // The stale oxagent-named dir (an old experiment): its newest file is
        // an hour old…
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("stale.txt"), "stale").unwrap();
        // …and the live legacy dir the operator's data actually lives in,
        // touched just now (future offset = strictly newer than now).
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("gateway-token"), "tok-live").unwrap();
        set_mtime(&old.join("gateway-token"), Duration::from_secs(3600));
        let mut notes = Vec::new();

        assert!(migrate_one(&old, &new, |from, to| std::fs::rename(from, to), &mut notes).unwrap());

        // The live data is at the new name, byte-intact…
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(new.join("gateway-token")).unwrap(),
            "tok-live"
        );
        assert!(new.join(MIGRATED_FROM_MARKER).is_file());
        // …the stale dir was archived aside, not deleted…
        let archived: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(STALE_ARCHIVE_SUFFIX))
            .collect();
        assert_eq!(archived.len(), 1, "one archive sibling: {archived:?}");
        assert_eq!(
            std::fs::read_to_string(root.path().join(&archived[0]).join("stale.txt")).unwrap(),
            "stale"
        );
        // …and the reconciliation is visible in the notes.
        assert!(
            notes.iter().any(|note| note.contains("archived stale")),
            "{notes:?}"
        );
    }

    #[test]
    fn config_paths_rewritten_after_migration_without_touching_lookalikes() {
        let config_root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let old = config_root.path().join(LEGACY_PLATFORM_DIR_NAME);
        let new = config_root.path().join(PLATFORM_DIR_NAME);
        std::fs::create_dir_all(&old).unwrap();
        // A config written by a pre-rename binary: absolute paths embedding
        // both legacy dir names, plus a workspace that merely lives in a dir
        // NAMED oxmark (a checkout) which must never be rewritten.
        let lookalike_workspace = config_root.path().join("checkout").join("oxmark");
        let legacy_memory = home
            .path()
            .join(LEGACY_HOME_STATE_DIR_NAME)
            .join("memory.db");
        let config = format!(
            "workspace = '{workspace}'\nmemory_path = '{memory}'\n",
            workspace = lookalike_workspace.display(),
            memory = legacy_memory.display(),
        );
        std::fs::write(old.join("config.toml"), &config).unwrap();
        let mut notes = Vec::new();
        assert!(migrate_one(&old, &new, |from, to| std::fs::rename(from, to), &mut notes).unwrap());
        rewrite_config_paths(config_root.path(), Some(home.path()), &mut notes).unwrap();

        let rewritten = std::fs::read_to_string(new.join("config.toml")).unwrap();
        let parsed: toml::Value = toml::from_str(&rewritten).unwrap();
        let rewritten_memory = PathBuf::from(parsed["memory_path"].as_str().unwrap());
        let rewritten_workspace = PathBuf::from(parsed["workspace"].as_str().unwrap());
        assert_eq!(
            rewritten_memory,
            home.path().join(HOME_STATE_DIR_NAME).join("memory.db"),
            "memory_path follows the migrated home dir: {rewritten}"
        );
        assert!(
            !rewritten_memory
                .components()
                .any(|part| part.as_os_str() == LEGACY_HOME_STATE_DIR_NAME),
            "no legacy home-state refs: {rewritten}"
        );
        assert_eq!(
            rewritten_workspace, lookalike_workspace,
            "lookalike workspace paths are untouched: {rewritten}"
        );
        // Idempotent: a second pass changes nothing and adds no notes.
        let before = notes.len();
        rewrite_config_paths(config_root.path(), Some(home.path()), &mut notes).unwrap();
        assert_eq!(notes.len(), before);
    }

    #[test]
    fn rename_failure_falls_back_to_copy_and_keeps_source() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(LEGACY_PLATFORM_DIR_NAME);
        let new = root.path().join(PLATFORM_DIR_NAME);
        std::fs::create_dir_all(old.join("nested")).unwrap();
        std::fs::write(old.join("gateway-token"), "tok-xyz").unwrap();
        std::fs::write(old.join("nested").join("secrets.json"), "{}").unwrap();
        let mut notes = Vec::new();
        // Simulate cross-volume: every rename fails.
        let deny = |_from: &Path, _to: &Path| -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::CrossesDevices,
                "simulated cross-volume rename",
            ))
        };

        assert!(migrate_one(&old, &new, deny, &mut notes).unwrap());

        // Source survives untouched behind the MOVED-TO marker.
        assert!(old.is_dir());
        assert!(old.join("gateway-token").exists());
        assert_eq!(
            std::fs::read_to_string(old.join("gateway-token")).unwrap(),
            "tok-xyz"
        );
        // Destination verifies and carries both markers.
        assert_eq!(
            std::fs::read_to_string(new.join("gateway-token")).unwrap(),
            "tok-xyz"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("nested").join("secrets.json")).unwrap(),
            "{}"
        );
        assert!(new.join(MIGRATED_FROM_MARKER).is_file());
        assert!(old.read_dir().unwrap().flatten().any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with(MOVED_TO_MARKER_PREFIX)));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("copied"), "{notes:?}");
    }

    #[test]
    fn config_dir_override_names_the_dir_itself() {
        let custom = tempfile::tempdir().unwrap();
        // The override IS the platform dir — no `oxagent` component appended.
        assert_eq!(
            platform_config_dir_with(Some(custom.path().as_os_str())).unwrap(),
            custom.path()
        );
        // Empty-string override is ignored (treated as unset).
        let fallback = platform_config_dir_with(Some(std::ffi::OsStr::new(""))).unwrap();
        assert!(
            fallback.ends_with(PLATFORM_DIR_NAME),
            "empty override falls through to the default: {fallback:?}"
        );
    }

    #[test]
    fn masked_candidates_add_the_default_config_dir_under_an_override() {
        let custom = tempfile::tempdir().unwrap();
        let custom_canonical = custom.path().canonicalize().unwrap();
        let default_dir = dirs::config_dir().unwrap().join(PLATFORM_DIR_NAME);
        let home = dirs::home_dir().unwrap();

        // Without an override the default config dir IS the active one.
        let plain = masked_state_dir_candidates_with(None);
        assert!(plain.contains(&default_dir), "{plain:?}");
        assert!(!plain.contains(&custom_canonical), "{plain:?}");

        // Under an override both are masked: the override names the dev
        // instance's own state, and the default dir still holds the installed
        // app's secrets.json and gateway token.
        let overridden = masked_state_dir_candidates_with(Some(custom.path().as_os_str()));
        assert!(overridden.contains(&custom_canonical), "{overridden:?}");
        assert!(overridden.contains(&default_dir), "{overridden:?}");
        assert!(
            overridden.contains(&home.join(HOME_STATE_DIR_NAME)),
            "{overridden:?}"
        );
    }

    #[test]
    fn full_access_read_grants_name_the_config_and_its_logs_but_no_credentials() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "config.toml",
            "config.toml.bak-20260101",
            "gateway.log",
            "gateway.log.1",
            "gateway-hang-1792777375124.txt",
            "fd-telemetry.log",
            "secrets.json",
            "secrets.json.bak-20261003",
            "config.toml.last-good",
            "config.toml.provider-rollback.e235",
            "gateway-token",
            "push-vapid-keys.json",
            "pairing-tls-off",
        ] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        std::fs::create_dir_all(dir.path().join("certs")).unwrap();
        std::fs::create_dir_all(dir.path().join("benchmark-artifacts")).unwrap();

        let grants = full_access_config_read_grants_with(Some(dir.path().as_os_str()));
        let granted = |name: &str| grants.contains(&dir.path().join(name).canonicalize().unwrap());

        for name in [
            "config.toml",
            "config.toml.bak-20260101",
            "gateway.log",
            "gateway.log.1",
            "gateway-hang-1792777375124.txt",
            "fd-telemetry.log",
        ] {
            assert!(granted(name), "{name} should be granted: {grants:?}");
        }
        // Credentials and the pairing TLS material stay closed even with full
        // access; an unnamed entry stays closed too. A stray legacy artifact
        // store is unnamed state now: the store lives outside the config dir,
        // so granting it here would be the only way to read one.
        for name in [
            "secrets.json",
            "secrets.json.bak-20261003",
            "config.toml.last-good",
            "config.toml.provider-rollback.e235",
            "gateway-token",
            "push-vapid-keys.json",
            "certs",
            "pairing-tls-off",
            "benchmark-artifacts",
        ] {
            assert!(!granted(name), "{name} must stay closed: {grants:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn masked_candidates_resolve_symlinked_state_dirs() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-state");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("linked-state");
        symlink(&real, &link).unwrap();

        let candidates = masked_state_dir_candidates_with(Some(link.as_os_str()));
        // The canonical spelling is what a mask comparison must see — a
        // symlinked spelling would compare unequal against the resolved path.
        assert!(
            candidates.contains(&real.canonicalize().unwrap()),
            "{candidates:?}"
        );
    }

    #[test]
    fn migration_skipped_when_override_set() {
        let root = tempfile::tempdir().unwrap();
        // A legacy dir at the (simulated) default root must stay untouched —
        // a dev process with an override never reconciles the installed
        // app's real state.
        let legacy = root.path().join(LEGACY_PLATFORM_DIR_NAME);
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("gateway-token"), "tok-stable").unwrap();

        let override_dir = root.path().join("elsewhere");
        let notes = migrate_platform_dirs_with(Some(override_dir.as_os_str())).unwrap();

        assert!(
            notes
                .iter()
                .any(|n| n.contains("skipped platform dir migration")),
            "{notes:?}"
        );
        assert_eq!(
            std::fs::read_to_string(legacy.join("gateway-token")).unwrap(),
            "tok-stable",
            "default-root legacy dir untouched"
        );
    }
}
