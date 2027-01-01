//! Read-only deployment checks and explicit, value-preserving config migrations.
//!
//! Semantics this module guarantees to the operator:
//!
//! - `check` validates the primary document without gateway recovery. Registered retired keys never fail it — they
//!   come back as warnings (names only, never values) because the loader
//!   tolerates them. A `check` failure blocks deployment.
//! - `migrate` parks registered retired keys under `[legacy]` with a
//!   comment naming the retirement, and carries renamed keys' values to
//!   their new location. It never deletes an operator value.
//! - `--prune-legacy` is the explicit cleanup lever for parked keys.

use crate::retired::{self, RetiredKey};
use crate::{Config, ConfigManager};
use shared::error::{Error, Result};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Deployment receipt contains paths and key names, never config values.
#[derive(Debug)]
pub struct ConfigPreflight {
    pub path: PathBuf,
    /// Migrate only: registered keys this run parked under `[legacy]`.
    pub changed_keys: Vec<String>,
    /// Check and migrate: tolerated legacy keys, by name, with their
    /// retirement notes. Never config values.
    pub warnings: Vec<String>,
    pub backup: Option<PathBuf>,
}

impl ConfigPreflight {
    fn empty(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            changed_keys: Vec::new(),
            warnings: Vec::new(),
            backup: None,
        }
    }
}

/// Check the persisted schema without writes. Registered retired keys are
/// warnings (the loader tolerates them at boot). Recovery is not preflight:
/// missing files, unknown keys, invalid
/// values fail; no defaults synthesis and no environment overrides.
pub fn check_config(path: &Path) -> Result<ConfigPreflight> {
    let content = fs::read_to_string(path)?;
    let legacy_on_disk = parse_document(&content)
        .map(|document| retired::parked_names(&document))
        .unwrap_or_default();
    let mut receipt = ConfigPreflight::empty(path);
    receipt
        .warnings
        .extend(legacy_on_disk.iter().map(|name| parked_warning(name)));
    if strict_validate(&content).is_ok() {
        return Ok(receipt);
    }
    // Strict parse failed �� is it ONLY registered retired keys? Lift them
    // in memory and re-validate: if the relocated document parses and
    // validates, a boot would succeed with warnings, so this check does too.
    let mut document = parse_document(&content)?;
    let relocated = retired::relocate(&mut document);
    if relocated.is_empty() {
        return Err(Error::Config(
            "Config schema check failed; review the config privately or run config migrate --dry-run"
                .into(),
        ));
    }
    let candidate = document.to_string();
    if strict_validate(&candidate).is_err() {
        return Err(Error::Config(
            "Config schema check failed; review the config privately or run config migrate --dry-run"
                .into(),
        ));
    }
    receipt.warnings.extend(relocated.iter().map(|entry| {
        format!(
            "legacy key `{}` tolerated this boot — {} (config migrate parks it under [legacy])",
            entry.dotted, entry.note
        )
    }));
    Ok(receipt)
}

fn strict_validate(content: &str) -> Result<()> {
    // TOML diagnostics can include source lines and secret values. Only the
    // error class crosses the deployment boundary.
    let config: Config = toml::from_str(content).map_err(|_| {
        Error::Config(
            "Config schema check failed; review the config privately or run config migrate --dry-run"
                .into(),
        )
    })?;
    config.validate_document().map_err(|_| {
        Error::Config("Config validation failed; review configured constraints privately".into())
    })
}

fn parse_document(content: &str) -> Result<toml_edit::DocumentMut> {
    content
        .parse()
        .map_err(|_| Error::Config("Config is not valid TOML; no migration applied".into()))
}

fn parked_warning(name: &str) -> String {
    format!("key `{name}` is parked under [legacy] — no runtime feature reads it")
}

fn migration_candidate(
    content: &str,
    registry: &[RetiredKey],
) -> Result<(String, Vec<String>, Vec<String>)> {
    let mut document = parse_document(content)?;
    let relocated = retired::relocate_with(&mut document, registry);
    if relocated.is_empty() {
        strict_validate(content)?;
        return Ok((content.to_owned(), Vec::new(), Vec::new()));
    }
    retired::park(&mut document, &relocated);
    let candidate = document.to_string();
    // The parked form must be a valid, bootable config on its own.
    strict_validate(&candidate)?;
    let changed = relocated
        .iter()
        .map(|entry| entry.dotted.clone())
        .collect::<Vec<_>>();
    let warnings = relocated
        .iter()
        .map(|entry| format!("parked `{}` under [legacy] — {}", entry.dotted, entry.note))
        .collect::<Vec<_>>();
    Ok((candidate, changed, warnings))
}

fn prune_candidate(content: &str) -> Result<(String, Vec<String>, Vec<String>)> {
    let mut document = parse_document(content)?;
    let names = retired::parked_names(&document);
    if names.is_empty() {
        strict_validate(content)?;
        return Ok((content.to_owned(), Vec::new(), Vec::new()));
    }
    document.remove("legacy");
    let candidate = document.to_string();
    strict_validate(&candidate)?;
    let changed = names.clone();
    let warnings = names
        .into_iter()
        .map(|name| format!("pruned parked `{name}` (values remain in the backup)"))
        .collect::<Vec<_>>();
    Ok((candidate, changed, warnings))
}

fn private_create(path: &Path, content: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(content)?;
    file.sync_all()?;
    Ok(())
}

struct MigrationLock(PathBuf);
impl Drop for MigrationLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Migrate registered retired keys (park under `[legacy]`) or, with
/// `prune_legacy`, drop the parked section. A dry run never writes; apply
/// creates a private, unique backup and atomically replaces the file.
/// Symlink targets are refused so backup and replacement refer to one file.
pub fn migrate_config(path: &Path, dry_run: bool, prune_legacy: bool) -> Result<ConfigPreflight> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(Error::Config(
            "Migration requires a regular config file, not a symlink".into(),
        ));
    }
    let _lock = if dry_run {
        None
    } else {
        let lock_path = path.with_extension("toml.migration-lock");
        private_create(&lock_path, b"config migration in progress\n")?;
        Some(MigrationLock(lock_path))
    };
    let original = fs::read_to_string(path)?;
    let (candidate, changed_keys, warnings) = if prune_legacy {
        prune_candidate(&original)?
    } else {
        migration_candidate(&original, retired::RETIRED_CONFIG_KEYS)?
    };
    let mut receipt = ConfigPreflight {
        path: path.to_path_buf(),
        changed_keys,
        warnings,
        backup: None,
    };
    if dry_run || receipt.changed_keys.is_empty() {
        return Ok(receipt);
    }
    let nonce: u64 = rand::random();
    let backup = path.with_extension(format!("toml.bak.{nonce:016x}"));
    let staged = path.with_extension(format!("toml.new.{nonce:016x}"));
    private_create(&backup, original.as_bytes())?;
    receipt.backup = Some(backup);
    let result = (|| {
        private_create(&staged, candidate.as_bytes())?;
        strict_validate(&fs::read_to_string(&staged)?)?;
        if fs::read_to_string(path)? != original {
            return Err(Error::Config(
                "Config changed during migration; deployment blocked".into(),
            ));
        }
        fs::rename(&staged, path)?;
        strict_validate(&fs::read_to_string(path)?)?;
        Ok(receipt)
    })();
    let _ = fs::remove_file(staged);
    result
}

/// Cut over an already populated catalog. The caller proves that SQLite is
/// ready using a read-only validator before any file is replaced.
pub fn migrate_provider_catalog(
    path: &Path,
    dry_run: bool,
    verify: impl FnOnce(&Config, &Config) -> Result<Vec<String>>,
) -> Result<ConfigPreflight> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(Error::Config(
            "Provider migration requires a regular config file".into(),
        ));
    }
    let _lock = if dry_run {
        None
    } else {
        let lock_path = path.with_extension("toml.migration-lock");
        private_create(&lock_path, b"provider migration in progress\n")?;
        Some(MigrationLock(lock_path))
    };
    let original = fs::read_to_string(path)?;
    let before = Config::parse_text(&original, path).map_err(|_| {
        Error::Config("Primary config failed validation; no provider migration applied".into())
    })?;
    let mut receipt = ConfigPreflight::empty(path);
    if before.multi_agent.catalog_version.is_some() {
        receipt.warnings = verify(&before, &before)?;
        return Ok(receipt);
    }
    let mut document = parse_document(&original)?;
    if !document.contains_key("multi_agent") {
        document["multi_agent"] = toml_edit::Item::Table(toml_edit::Table::new());
        if let Some(id) = &before.multi_agent.default_agent {
            document["multi_agent"]["default_agent"] = toml_edit::value(id);
        }
    }
    let routing = document["multi_agent"]
        .as_table_like_mut()
        .ok_or_else(|| Error::Config("Invalid multi_agent section".into()))?;
    routing.remove("agents");
    routing.remove("connections");
    routing.insert("catalog_version", toml_edit::value(1));
    let text = document.to_string();
    let after = Config::parse_text(&text, path)
        .map_err(|_| Error::Config("Candidate provider document failed validation".into()))?;
    receipt.warnings = verify(&before, &after)?;
    receipt
        .changed_keys
        .push("multi_agent.catalog_version".into());
    if dry_run {
        return Ok(receipt);
    }
    let nonce: u64 = rand::random();
    let backup = path.with_extension(format!("toml.provider-rollback.{nonce:016x}"));
    private_create(&backup, original.as_bytes())?;
    if fs::read_to_string(path)? != original {
        return Err(Error::Config(
            "Config changed during provider migration; it was not replaced".into(),
        ));
    }
    crate::write_private_config(path, text.as_bytes())?;
    receipt.backup = Some(backup);
    Ok(receipt)
}

/// Resolve the same explicit/default profile as the gateway without creating it.
pub fn config_target(explicit: Option<PathBuf>) -> Result<PathBuf> {
    explicit.map_or_else(ConfigManager::default_config_path, Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        (dir, path, text)
    }

    #[test]
    fn check_is_read_only_and_requires_existing_file() {
        let (_dir, path, text) = fixture();
        assert!(check_config(&path).is_err());
        assert!(!path.exists());
        fs::write(&path, &text).unwrap();
        let receipt = check_config(&path).unwrap();
        assert!(receipt.warnings.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn retired_keys_are_tolerated_by_check_and_never_written() {
        let (_dir, path, text) = fixture();
        let mut document: toml::Value = toml::from_str(&text).unwrap();
        document["agent"]["loop"]
            .as_table_mut()
            .unwrap()
            .insert("leaked_markup_recovery".into(), toml::Value::Boolean(true));
        let original = format!(
            "{}\n[self_improvement]\nenabled = true\n",
            toml::to_string(&document).unwrap()
        );
        fs::write(&path, &original).unwrap();
        let receipt = check_config(&path).unwrap();
        assert_eq!(receipt.warnings.len(), 2, "{:?}", receipt.warnings);
        assert!(receipt.warnings[0].contains("self_improvement"));
        assert!(receipt
            .warnings
            .iter()
            .any(|w| w.contains("leaked_markup_recovery")));
        assert!(!receipt.warnings.iter().any(|w| w.contains("true")));
        // Tolerance is read-only: the file the operator owns is untouched.
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn retired_cache_policy_is_parked_without_changing_the_file_on_load() {
        let (_dir, path, text) = fixture();
        let mut document: toml::Value = toml::from_str(&text).unwrap();
        document["agent"]["loop"].as_table_mut().unwrap().insert(
            "cache_control_breakpoints".into(),
            toml::Value::Boolean(false),
        );
        let original = toml::to_string(&document).unwrap();
        fs::write(&path, &original).unwrap();
        let key = "agent.loop.cache_control_breakpoints";
        assert!(check_config(&path)
            .unwrap()
            .warnings
            .iter()
            .any(|w| w.contains(key)));
        Config::parse_text(&original, &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let receipt = migrate_config(&path, false, false).unwrap();
        assert_eq!(receipt.changed_keys, [key]);
        let migrated: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(migrated["legacy"][key].as_bool(), Some(false));
        assert!(migrated["agent"]["loop"]
            .get("cache_control_breakpoints")
            .is_none());
    }

    #[test]
    fn retired_provider_values_require_an_explicit_transport_choice() {
        let (_dir, path, text) = fixture();
        let mut doc: toml::Value = toml::from_str(&text).unwrap();
        let profile = &mut doc["multi_agent"]["agents"]["local"]["provider"];
        profile["api_mode"] = "messages".into();
        profile
            .as_table_mut()
            .unwrap()
            .insert("thinking_style".into(), "messages_budget".into());
        let original = format!("{}\n[multi_agent.connections.test]\nbase_url = 'https://example.org'\napi_mode = 'messages'\n",toml::to_string(&doc).unwrap());
        fs::write(&path, &original).unwrap();
        assert_eq!(check_config(&path).unwrap().warnings.len(), 3);
        let parsed = Config::parse_text(&original, &path).unwrap();
        assert!(parsed.multi_agent.agents["local"]
            .provider
            .thinking_style
            .is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let dry = migrate_config(&path, true, false).unwrap();
        assert_eq!(dry.changed_keys.len(), 3);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        migrate_config(&path, false, false).unwrap();
        let migrated: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let multi = &migrated["multi_agent"];
        assert_eq!(
            multi["connections"]["test"]["api_mode"].as_str(),
            Some("disabled")
        );
        assert_eq!(
            multi["agents"]["local"]["provider"]["api_mode"].as_str(),
            Some("disabled")
        );
        assert_eq!(
            migrated["legacy"]["multi_agent.agents.local.provider.thinking_style"].as_str(),
            Some("messages_budget")
        );
        assert!(migrate_config(&path, true, false)
            .unwrap()
            .changed_keys
            .is_empty());
        fs::write(&path, original.replace("messages", "misspelled")).unwrap();
        assert!(check_config(&path).is_err());
    }

    #[test]
    fn unknown_keys_still_fail_the_check() {
        let (_dir, path, text) = fixture();
        let original = format!("{text}\n[unknown_section]\nport = 1\n");
        fs::write(&path, &original).unwrap();
        let error = check_config(&path).unwrap_err().to_string();
        assert!(error.contains("Config schema check failed"));
        assert!(!error.contains("port = 1"), "no config values in receipts");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn migrate_parks_under_legacy_preserves_values_and_is_idempotent() {
        let (dir, path, text) = fixture();
        let mut document: toml::Value = toml::from_str(&text).unwrap();
        document["grug_agents"].as_table_mut().unwrap().insert(
            "default_roster".into(),
            toml::Value::Array(vec!["operator-model".into()]),
        );
        let original = format!(
            "{}\n[self_improvement]\nenabled = true\n",
            toml::to_string(&document).unwrap()
        );
        fs::write(&path, &original).unwrap();

        let dry = migrate_config(&path, true, false).unwrap();
        assert_eq!(
            dry.changed_keys,
            vec!["self_improvement", "grug_agents.default_roster"]
        );
        assert!(dry.backup.is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let receipt = migrate_config(&path, false, false).unwrap();
        let backup = receipt.backup.unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        assert_eq!(receipt.changed_keys.len(), 2);
        assert!(receipt.warnings.iter().any(|w| w.contains("parked")));

        // Nothing was deleted: both keys live under [legacy] with their
        // values, and the file parses everywhere.
        let migrated: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            migrated["legacy"]["self_improvement"]["enabled"],
            toml::Value::Boolean(true)
        );
        assert_eq!(
            migrated["legacy"]["grug_agents.default_roster"][0],
            toml::Value::String("operator-model".into())
        );
        check_config(&path).unwrap();

        // Idempotent: nothing left to park, no new backup.
        let again = migrate_config(&path, false, false).unwrap();
        assert!(again.changed_keys.is_empty());
        assert!(again.backup.is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [&path, &backup] {
                assert_eq!(
                    fs::metadata(file).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }

    #[test]
    fn prune_legacy_removes_the_parked_section_with_backup() {
        let (dir, path, text) = fixture();
        let parked = format!("{text}\n[legacy]\n\"self_improvement\" = {{ enabled = true }}\n");
        fs::write(&path, &parked).unwrap();
        let dry = migrate_config(&path, true, true).unwrap();
        assert_eq!(dry.changed_keys, vec!["self_improvement"]);
        assert!(fs::read_to_string(&path).unwrap().contains("[legacy]"));
        let receipt = migrate_config(&path, false, true).unwrap();
        assert!(receipt.backup.is_some());
        assert!(!fs::read_to_string(&path).unwrap().contains("[legacy]"));
        check_config(&path).unwrap();
        // Prune with nothing parked is a no-op: config + one backup remain.
        let again = migrate_config(&path, false, true).unwrap();
        assert!(again.changed_keys.is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn concurrent_migration_lock_is_not_overwritten() {
        let (_dir, path, text) = fixture();
        fs::write(&path, &text).unwrap();
        let lock = path.with_extension("toml.migration-lock");
        fs::write(&lock, "other writer").unwrap();
        assert!(migrate_config(&path, false, false).is_err());
        assert_eq!(fs::read_to_string(lock).unwrap(), "other writer");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_not_replaced() {
        let (dir, path, text) = fixture();
        let real = dir.path().join("real.toml");
        fs::write(&real, text).unwrap();
        std::os::unix::fs::symlink(real, &path).unwrap();
        assert!(migrate_config(&path, false, false).is_err());
        assert!(path.is_symlink());
    }
}
