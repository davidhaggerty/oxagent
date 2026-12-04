//! Secret reference resolution for `api_key_ref` values.
//!
//! References take three forms:
//! - `file:<name>` — a **0600 plaintext store** at `<config-dir>/oxagent/secrets.json`,
//!   the **default for newly-saved keys**. The same no-prompt-at-rest model as
//!   `~/.aws/credentials`, `~/.kube/config`, and `~/.npmrc`: security derives
//!   from the OS user account + full-disk encryption, not a prompt broker. This
//!   is the backend recommended for dev machines because it never prompts —
//!   unlike the keychain, where macOS re-prompts on every binary rebuild (the
//!   item ACL is bound to the code signature).
//! - `env:<NAME>` — an environment variable.
//! - `keyring:<service>/<account>` — the OS secret store (Keychain Services on
//!   macOS, Credential Manager on Windows, Secret Service on Linux). Still
//!   available as an explicit opt-in; existing `keyring:` refs keep working.
//!   On Linux the Secret Service backend is a build-time feature
//!   (`--features llm-providers/linux-keyring`) because it requires D-Bus —
//!   headless container builds must not; there a `keyring:` read classifies
//!   as [`SecretStoreError::Unavailable`].
//!
//! # The metadata model (why the status path never reads the keychain)
//!
//! A `keyring:` reference read on macOS surfaces a password prompt, so reading
//! one on every UI poll is unacceptable (the desktop polls
//! `/api/v1/provider-config` and `/api/v1/fleet` on a ~60 s cadence). OxAgent
//! therefore keeps **two** metadata-only signals on hand and reads neither of
//! them through the OS secret store:
//!
//! 1. A persisted **non-secret `secret_configured: bool`** on each provider
//!    profile ([`crate::types::ProviderConfig`]), flipped **write-driven
//!    only**: [`set_secret_ref`] succeeds → the caller sets it `true`;
//!    [`delete_secret_ref`] removes an entry → it returns `false` and the
//!    caller sets it `false`. The gateway's `provider-config` and `fleet`
//!    projections read that flag.
//! 2. **Provider health is an unauthenticated reachability probe**
//!    ([`crate::openai::OpenAIProvider`]'s `health_check` impl), NOT a
//!    key-authenticated request — so the `/api/v1/fleet` poll never resolves a
//!    key. Whether a key is configured is reported separately via signal 1.
//!
//! Together these mean no periodic poll touches the OS secret store. The
//! actual secret is resolved only when a real provider request needs it (see
//! [`crate::openai::OpenAIProvider::api_key`]).
//!
//! # Cross-platform backends
//!
//! The OS store backend is selected per-target in `Cargo.toml`: Keychain
//! Services on macOS, Credential Manager on Windows, and the Secret Service
//! (via `linux-native-sync-persistent`) on Linux. On a headless Linux box with
//! no Secret Service, reads return [`SecretStoreError::Unavailable`] rather
//! than crashing — distinct from [`SecretStoreError::Missing`] (no entry) and
//! [`SecretStoreError::Locked`] (store present but locked). We never collapse
//! these: a locked keyring is a different situation from a key the user never
//! configured.

use shared::error::{Error, Result};
use std::path::PathBuf;

const KEYRING_PREFIX: &str = "keyring:";
const ENV_PREFIX: &str = "env:";
const FILE_PREFIX: &str = "file:";

// Compile-time guard against the silent in-memory mock-store footgun.
//
// `Cargo.toml` enables exactly one *real* `keyring` backend per target:
//   macOS   → apple-native (always)
//   Windows → windows-native (always)
//   Linux   → linux-native-sync-persistent + crypto-rust, behind the
//             `linux-keyring` feature (D-Bus must stay out of the default
//             headless/container build; see `keyring_backend` below)
// If that target-gating is ever removed or a feature is mis-spelled, `keyring`
// falls back to an in-memory mock that silently loses every key on restart
// (the failure the Cargo.toml comment warns about). This assertion ties the
// `target_os` set the backends depend on to a build error if it shrinks, so
// the regression can't land unnoticed. It does not detect a misspelled feature
// name on its own, but combined with the matrixed CI build across all three
// OSes (each selecting its native backend), a link/compile failure there is
// surfaced before release.
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
const _: () =
    panic!("OxAgent targets an OS with no real keyring backend configured; add one in Cargo.toml");

/// Platform-independent classification of a secret-store failure.
///
/// Preserved end-to-end (never collapsed to a single "missing") so callers and
/// the UI can distinguish "never configured" from "locked" from "no backend".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretStoreError {
    /// No matching entry exists (the user never stored a key here).
    Missing,
    /// The store exists but is locked (e.g. macOS keychain access denied, GNOME
    /// keyring locked). A prompt or unlock may resolve it.
    Locked,
    /// No secret-store backend is available (headless Linux without a Secret
    /// Service, D-Bus missing, etc.).
    Unavailable,
    /// The backend rejected the operation for a permission/policy reason.
    PermissionDenied,
    /// Anything else, with the underlying message for diagnostics.
    Other(String),
}

impl SecretStoreError {
    /// Map onto the shared error type for the request path. `Missing`/`Locked`
    /// are soft (a local provider may simply have no key); everything else is a
    /// hard [`Error::Secret`].
    pub fn to_request_error(&self) -> Error {
        match self {
            Self::Missing | Self::Locked => Error::Config(self.to_string()),
            Self::Unavailable | Self::PermissionDenied | Self::Other(_) => {
                Error::Secret(self.to_string())
            }
        }
    }
}

impl std::fmt::Display for SecretStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "secret is not configured"),
            Self::Locked => write!(f, "secret store is locked (access denied)"),
            Self::Unavailable => {
                write!(
                    f,
                    "no secret store available (is a keyring/Secret Service running?)"
                )
            }
            Self::PermissionDenied => write!(f, "secret store denied access"),
            Self::Other(detail) => write!(f, "secret store error: {detail}"),
        }
    }
}

impl std::error::Error for SecretStoreError {}

/// The keyring backend seam. Both cfg shapes expose the same four functions —
/// [`keyring_backend::available`], [`keyring_backend::get`], [`keyring_backend::set`],
/// [`keyring_backend::delete`] — classified as [`SecretStoreError`], so callers
/// keep one mapping (`to_request_error` / `Error::Secret`) regardless of build.
///
/// macOS and Windows always get the real OS store (non-optional target deps).
/// Linux gets it behind the `linux-keyring` feature: the Secret Service speaks
/// D-Bus, and the default headless/container Linux build must not require
/// `libdbus-1.so.3`. Without the feature the stub classifies every `keyring:`
/// operation `Unavailable` — the same shape a Linux box without a Secret
/// Service already produced — while `file:`/`env:` references are untouched.
#[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-keyring"))]
mod keyring_backend {
    use super::SecretStoreError;

    pub(super) fn from_keyring(error: keyring::Error) -> SecretStoreError {
        match error {
            // No underlying credential object.
            keyring::Error::NoEntry => SecretStoreError::Missing,
            // No (usable) storage backend — locked store, or no backend at all.
            keyring::Error::NoStorageAccess(_) => SecretStoreError::Locked,
            keyring::Error::PlatformFailure(_) => SecretStoreError::Unavailable,
            // Ambiguous matches / malformed credential payloads.
            keyring::Error::Ambiguous(_) => SecretStoreError::PermissionDenied,
            other => SecretStoreError::Other(other.to_string()),
        }
    }

    /// Whether the OS secret store answers at all: a sentinel lookup that is
    /// guaranteed not to exist. `Missing` ⇒ available; `Unavailable`/`Locked`
    /// ⇒ not; anything else conservatively available (we can't prove a
    /// negative, and a transient error shouldn't scare the user off `keyring:`).
    pub fn available() -> bool {
        // A name that will never collide with a real OxAgent entry.
        const SENTINEL: &str = "oxmark/__availability_probe__";
        match keyring::Entry::new(SENTINEL, SENTINEL) {
            Ok(entry) => match entry.get_password() {
                // NoEntry means the store answered — it's available.
                Err(keyring::Error::NoEntry) => true,
                // A value somehow present (shouldn't be) — store is clearly working.
                Ok(_) => true,
                Err(error) => !matches!(
                    from_keyring(error),
                    SecretStoreError::Unavailable | SecretStoreError::Locked
                ),
            },
            // Entry construction itself failed for a storage reason — treat as
            // unavailable only if it's a backend/platform failure.
            Err(error) => !matches!(
                from_keyring(error),
                SecretStoreError::Unavailable | SecretStoreError::Locked
            ),
        }
    }

    /// Read one entry. `Ok(None)` on `NoEntry`, matching the file store's
    /// missing-key semantics.
    pub fn get(service: &str, account: &str) -> Result<Option<String>, SecretStoreError> {
        match keyring::Entry::new(service, account)
            .map_err(from_keyring)?
            .get_password()
        {
            Ok(secret) => Ok(Some(secret).filter(|value| !value.is_empty())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(from_keyring(error)),
        }
    }

    pub fn set(service: &str, account: &str, secret: &str) -> Result<(), SecretStoreError> {
        keyring::Entry::new(service, account)
            .map_err(from_keyring)?
            .set_password(secret)
            .map_err(from_keyring)
    }

    /// Remove one entry. `Ok(false)` when it was already absent.
    pub fn delete(service: &str, account: &str) -> Result<bool, SecretStoreError> {
        match keyring::Entry::new(service, account)
            .map_err(from_keyring)?
            .delete_credential()
        {
            Ok(()) => Ok(true),
            // Already absent — nothing to delete; report "not removed".
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(error) => Err(from_keyring(error)),
        }
    }
}

// The Linux build without `linux-keyring`: no keyring crate is linked, so
// every `keyring:` operation classifies `Unavailable` with a message naming
// the way back.
#[cfg(not(any(target_os = "macos", target_os = "windows", feature = "linux-keyring")))]
mod keyring_backend {
    use super::SecretStoreError;

    fn unavailable() -> SecretStoreError {
        SecretStoreError::Other(
            "the Secret Service backend is not compiled into this build (D-Bus-free \
             container artifact); use env:/file: secret references, or rebuild with \
             --features llm-providers/linux-keyring for keyring: support"
                .to_string(),
        )
    }

    pub fn available() -> bool {
        false
    }

    pub fn get(_service: &str, _account: &str) -> Result<Option<String>, SecretStoreError> {
        Err(unavailable())
    }

    pub fn set(_service: &str, _account: &str, _secret: &str) -> Result<(), SecretStoreError> {
        Err(unavailable())
    }

    pub fn delete(_service: &str, _account: &str) -> Result<bool, SecretStoreError> {
        Err(unavailable())
    }
}

pub fn provider_api_key_ref(agent_id: &str) -> String {
    // The keyring SERVICE namespace keeps the `oxmark` spelling on purpose:
    // it names entries already stored in users' OS keychains, and a rename
    // here would orphan every saved provider key (the one storage contract
    // the 0.4.0 rename deliberately does not touch).
    format!("keyring:oxmark/provider/{agent_id}/api_key")
}

/// The default secret reference for newly-saved provider keys, pointing at the
/// **no-prompt file store** rather than the OS keychain. This is the new default
/// (the keychain `provider_api_key_ref` above remains available as an explicit
/// opt-in). Existing keychain-backed providers keep working unchanged; only
/// keys saved through the UI/onboard after this change land in the file store.
///
/// The store is `secrets.json` in the OxAgent config dir, written 0600 — the same
/// no-prompt-at-rest model as `~/.aws/credentials`. See the module-level docs in
/// `provider_config.rs` for the full rationale.
pub fn provider_api_key_ref_file(agent_id: &str) -> String {
    format!("file:provider/{agent_id}/api_key")
}

/// Resolve the path to the OxAgent config dir, mirroring
/// `config::ConfigManager::default_config_path()` without the final
/// `config.toml` push. Duplicated here because `llm-providers` deliberately
/// doesn't depend on `config` (the dependency would point the wrong way).
///
/// A thread-local override ([`TEST_SECRETS_FILE`]) lets unit tests point the
/// store at a `tempfile` directory without racing on a process-global env var
/// (tests run in parallel within one process). Production never sets it and
/// always resolves to the real OxAgent config dir.
fn secrets_file_path() -> Result<PathBuf> {
    // Test override: only compiled in under `test` or `test-support`, so this
    // branch (and the `TEST_SECRETS_FILE` static) is absent from release builds.
    #[cfg(any(test, feature = "test-support"))]
    if let Some(path) = TEST_SECRETS_FILE.with(|cell| cell.borrow().clone()) {
        return Ok(path);
    }
    // OXAGENT_CONFIG_DIR mirrors config::platform_config_dir()'s override —
    // kept local because the config crate depends on this one, so the
    // dependency can't be reversed. The override IS the platform dir (no
    // `oxagent` component appended).
    let mut path = match std::env::var_os("OXAGENT_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            let mut path = dirs::config_dir()
                .ok_or_else(|| Error::Config("Could not determine config directory".to_string()))?;
            path.push("oxagent");
            path
        }
    };
    path.push("secrets.json");
    Ok(path)
}

// Thread-local path override for the file store. `None` in production; tests
// set it to a `tempfile` path so they run isolated and in parallel without
// touching the real config dir or racing on an env var.
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_SECRETS_FILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Test-only helper to point the file store at a temp path. Returns a guard
/// that restores the prior value on drop. Downstream crates' tests (gateway,
/// cli) use this so their provider-config tests don't write to the real config
/// dir when they exercise `set_secret_ref` / `delete_secret_ref`.
#[cfg(any(test, feature = "test-support"))]
pub fn test_override_secrets_file(path: std::path::PathBuf) -> SecretsFileOverrideGuard {
    let prior = TEST_SECRETS_FILE.with(|cell| cell.borrow_mut().replace(path));
    SecretsFileOverrideGuard { prior }
}

#[cfg(any(test, feature = "test-support"))]
pub struct SecretsFileOverrideGuard {
    prior: Option<PathBuf>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for SecretsFileOverrideGuard {
    fn drop(&mut self) {
        TEST_SECRETS_FILE.with(|cell| {
            *cell.borrow_mut() = self.prior.take();
        });
    }
}

/// Validate a `file:` key name. Only `[A-Za-z0-9._-]` plus `/` (for the
/// provider-namespacing convention `provider/<id>/api_key`) is permitted; this
/// blocks path traversal (`..`, leading `/`) and any character that could
/// escape the single secrets file. The value lives as a JSON key, not a path
/// component, but enforcing a safe charset keeps the surface predictable.
fn parse_file_ref(reference: &str) -> Result<Option<&str>> {
    let Some(name) = reference.strip_prefix(FILE_PREFIX) else {
        return Ok(None);
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Config(format!(
            "Invalid file secret reference '{reference}'; key name is required"
        )));
    }
    // Reject any component that is empty (consecutive `/` or leading/trailing)
    // or equals `..` — the two traversal shapes that matter.
    for component in name.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(Error::Config(format!(
                "Invalid file secret reference '{reference}'; empty or path-traversal component"
            )));
        }
    }
    // Allow only the safe charset.
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
    {
        return Err(Error::Config(format!(
            "Invalid file secret reference '{reference}'; only alphanumeric, '.', '-', '_', and '/' are allowed"
        )));
    }
    Ok(Some(name))
}

/// Read the secrets file as a JSON object. Returns an empty map when the file
/// doesn't exist yet (first write creates it).
fn load_secrets_file(path: &std::path::Path) -> Result<std::collections::BTreeMap<String, String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(error) => Err(error.into()),
    }
}

/// Serialize the map and write it back with 0600 permissions. The config dir
/// already exists (created by `ConfigManager::new`); the file is created on
/// first write. We write to a temp file in the same directory and rename for
/// atomicity, then explicitly set 0600 — `OpenOptions` mode is ignored on
/// Windows, so we also chmod on Unix where the permission is meaningful.
fn write_secrets_file(
    path: &std::path::Path,
    secrets: &std::collections::BTreeMap<String, String>,
) -> Result<()> {
    use std::io::Write;

    let parent = path.parent().ok_or_else(|| {
        Error::Config(format!(
            "secrets path '{}' has no parent dir",
            path.display()
        ))
    })?;
    std::fs::create_dir_all(parent)?;
    let payload = serde_json::to_vec_pretty(secrets)?;

    // Temp file in the same dir so the rename is atomic on the same filesystem.
    let mut temp = parent.to_path_buf();
    temp.push(format!(".secrets.json.tmp.{}", std::process::id()));
    {
        // Create the temp file with 0600 from the start so there is no window
        // (between create and chmod) where the secrets payload is world-readable
        // on a shared system. The parent config dir is created with default
        // permissions by `create_dir_all` above, so it does not shield the file.
        let mut file = open_secret_file(&temp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
    }
    set_permissions_0600(&temp)?;
    replace_file(&temp, path)?;
    Ok(())
}

/// Rename `temp_path` over `target`. Windows `rename` fails when the
/// destination exists (`ERROR_ALREADY_EXISTS`), so the target is removed
/// first there — the write is a whole-map replacement, so no reader can
/// observe stale-plus-new content in the removed window.
fn replace_file(temp_path: &std::path::Path, target: &std::path::Path) -> Result<()> {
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

#[cfg(unix)]
fn open_secret_file(path: &std::path::Path) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?)
}

#[cfg(not(unix))]
fn open_secret_file(path: &std::path::Path) -> Result<std::fs::File> {
    Ok(std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?)
}

#[cfg(unix)]
fn set_permissions_0600(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_permissions_0600(_path: &std::path::Path) -> Result<()> {
    // On Windows the file ACL inherits from the parent dir (the user's
    // %APPDATA%\oxagent), which is already user-only by default. No-op.
    Ok(())
}

/// Read a single key from the file store. Returns `Ok(None)` when the key isn't
/// present (matching the `keyring::NoEntry` semantics in `read_keyring_secret`).
fn read_file_secret(name: &str) -> Result<Option<String>> {
    let path = secrets_file_path()?;
    let secrets = load_secrets_file(&path)?;
    Ok(secrets.get(name).cloned().filter(|v| !v.is_empty()))
}

/// Whether the OS secret store is usable at all, without storing or reading a
/// real secret. Thin over [`keyring_backend::available`] — see its doc for the
/// sentinel-probe outcome classification. Always `false` on a Linux build
/// without the `linux-keyring` feature.
///
/// Used by `oxagent doctor` to tell the user, on a headless box, that
/// `keyring:` refs won't work and to steer them to `env:` references instead.
pub fn secret_store_available() -> bool {
    keyring_backend::available()
}

/// Resolve a secret reference to its value. The **only** path that touches the
/// OS keychain on a read — used solely when a real provider request needs the
/// key. UI/status paths use [`secret_category_hint`] + the persisted
/// `secret_configured` flag instead.
pub fn resolve_secret_ref(reference: Option<&str>) -> Result<Option<String>> {
    let Some(reference) = reference.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };

    if let Some(name) = reference.strip_prefix(ENV_PREFIX) {
        return Ok(std::env::var(name.trim())
            .ok()
            .filter(|value| !value.is_empty()));
    }

    if let Some(name) = parse_file_ref(reference)? {
        return read_file_secret(name);
    }

    if let Some((service, account)) = parse_keyring_ref(reference)? {
        return read_keyring_secret(service, account);
    }

    Err(Error::Config(format!(
        "Unsupported secret reference '{}'; use keyring:<service>/<account>, env:<NAME>, or file:<name>",
        reference
    )))
}

/// Store a secret. On success the caller should set the provider's persisted
/// `secret_configured = true`.
pub fn set_secret_ref(reference: &str, secret: &str) -> Result<()> {
    let reference = reference.trim();
    if reference.starts_with(ENV_PREFIX) {
        return Err(Error::Config(
            "Cannot write env: secret references; set the environment variable outside OxAgent"
                .to_string(),
        ));
    }
    if let Some(name) = parse_file_ref(reference)? {
        let path = secrets_file_path()?;
        let mut secrets = load_secrets_file(&path)?;
        secrets.insert(name.to_string(), secret.to_string());
        return write_secrets_file(&path, &secrets);
    }
    let (service, account) = parse_keyring_ref(reference)?.ok_or_else(|| {
        Error::Config(format!(
            "Unsupported writable secret reference '{}'; use keyring:<service>/<account> or file:<name>",
            reference
        ))
    })?;
    keyring_backend::set(service, account, secret)
        .map_err(|error| Error::Secret(error.to_string()))?;
    Ok(())
}

/// Delete a secret. Returns whether an entry was actually removed (`false` when
/// the ref is unset/empty, or when no matching entry existed). On success the
/// caller should set the provider's persisted `secret_configured = false`.
pub fn delete_secret_ref(reference: Option<&str>) -> Result<bool> {
    let Some(reference) = reference.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(false);
    };

    // File store: load, remove, write back. `false` if the key wasn't there.
    if let Some(name) = parse_file_ref(reference)? {
        let path = secrets_file_path()?;
        let mut secrets = load_secrets_file(&path)?;
        if secrets.remove(name).is_some() {
            write_secrets_file(&path, &secrets)?;
            return Ok(true);
        }
        return Ok(false);
    }

    let Some((service, account)) = parse_keyring_ref(reference)? else {
        return Ok(false);
    };
    keyring_backend::delete(service, account).map_err(|error| Error::Secret(error.to_string()))
}

/// Derive a non-secret status label from a reference string alone — `keyring`
/// or `env` — without resolving it. Used by UI/status projections so the poll
/// path never touches the OS secret store. Returns `None` when there is no ref.
pub fn secret_category_hint(reference: Option<&str>) -> Option<&'static str> {
    let reference = reference.map(str::trim).filter(|value| !value.is_empty())?;
    if reference.starts_with(KEYRING_PREFIX) {
        Some("keyring")
    } else if reference.starts_with(ENV_PREFIX) {
        Some("env")
    } else if reference.starts_with(FILE_PREFIX) {
        Some("file")
    } else {
        Some("custom")
    }
}

fn parse_keyring_ref(reference: &str) -> Result<Option<(&str, &str)>> {
    let Some(path) = reference.strip_prefix(KEYRING_PREFIX) else {
        return Ok(None);
    };
    let (service, account) = path.split_once('/').ok_or_else(|| {
        Error::Config(format!(
            "Invalid keyring secret reference '{}'; expected keyring:<service>/<account>",
            reference
        ))
    })?;
    if service.trim().is_empty() || account.trim().is_empty() {
        return Err(Error::Config(format!(
            "Invalid keyring secret reference '{}'; service and account are required",
            reference
        )));
    }
    Ok(Some((service.trim(), account.trim())))
}

fn read_keyring_secret(service: &str, account: &str) -> Result<Option<String>> {
    keyring_backend::get(service, account).map_err(|error| error.to_request_error())
}

#[cfg(test)]
mod tests {
    //! Coverage for the pure / non-backend paths of secret resolution.
    //! Keyring-backed reads and writes are not exercised here (no test
    //! credential backend, and CI runs headless on Linux without a Secret
    //! Service); only the branches that short-circuit, classify, or error
    //! before/after touching the OS secret store.
    /// Serializes the tests that write a process-global environment variable.
    ///
    /// The environment is one process-wide map shared by every test thread in
    /// this binary, so a test that sets a var is writing state every other
    /// test reads. `ScopedEnv` holds this lock for the test's whole duration
    /// and puts the variable back on drop — including a value the operator
    /// had actually exported, which a bare `remove_var` would destroy.
    static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Exclusive, panic-safe scope for one environment variable.
    struct ScopedEnv {
        _lock: std::sync::MutexGuard<'static, ()>,
        key: &'static str,
        prior: Option<std::ffi::OsString>,
    }

    impl ScopedEnv {
        /// Sets `key` for the duration of the guard. A panicking test poisons
        /// the mutex; recovering the guard keeps one failure from cascading.
        fn set(key: &'static str, value: &str) -> Self {
            let lock = TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prior = std::env::var_os(key);
            std::env::set_var(key, value);
            Self {
                _lock: lock,
                key,
                prior,
            }
        }

        /// Unsets the variable while still holding the lock, so the
        /// "nothing in the environment" branch sees a clean slate.
        fn unset(key: &'static str) -> ScopedEnv {
            let lock = TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prior = std::env::var_os(key);
            std::env::remove_var(key);
            Self {
                _lock: lock,
                key,
                prior,
            }
        }
    }

    impl Drop for ScopedEnv {
        fn drop(&mut self) {
            match self.prior.take() {
                Some(prior) => std::env::set_var(self.key, prior),
                None => std::env::remove_var(self.key),
            }
        }
    }

    use super::*;

    #[test]
    fn provider_api_key_ref_format() {
        assert_eq!(
            provider_api_key_ref("local"),
            "keyring:oxmark/provider/local/api_key"
        );
    }

    #[test]
    fn resolve_secret_ref_none_when_missing_or_empty() {
        assert_eq!(resolve_secret_ref(None).unwrap(), None);
        assert_eq!(resolve_secret_ref(Some("")).unwrap(), None);
        // whitespace-only trims to empty
        assert_eq!(resolve_secret_ref(Some("   ")).unwrap(), None);
    }

    #[test]
    fn resolve_secret_ref_reads_env_var() {
        let _env = ScopedEnv::set("OXAGENT_TEST_SECRET", "supersecret");
        assert_eq!(
            resolve_secret_ref(Some("env:OXAGENT_TEST_SECRET")).unwrap(),
            Some("supersecret".to_string())
        );
    }

    #[test]
    fn resolve_secret_ref_env_trims_name_and_value() {
        let _env = ScopedEnv::set("OXAGENT_TEST_TRIM", "  spaced  ");
        assert_eq!(
            resolve_secret_ref(Some("env:  OXAGENT_TEST_TRIM  ")).unwrap(),
            // the env value itself is NOT trimmed (only the reference name is)
            Some("  spaced  ".to_string())
        );
    }

    #[test]
    fn resolve_secret_ref_env_none_when_var_unset() {
        let _env = ScopedEnv::unset("OXAGENT_DEFINITELY_UNSET");
        assert_eq!(
            resolve_secret_ref(Some("env:OXAGENT_DEFINITELY_UNSET")).unwrap(),
            None
        );
    }

    #[test]
    fn resolve_secret_ref_env_none_when_var_empty() {
        let _env = ScopedEnv::set("OXAGENT_TEST_EMPTY", "");
        assert_eq!(
            resolve_secret_ref(Some("env:OXAGENT_TEST_EMPTY")).unwrap(),
            None
        );
    }

    #[test]
    fn resolve_secret_ref_rejects_unsupported_prefix() {
        let err = resolve_secret_ref(Some("vault:foo/bar")).unwrap_err();
        assert!(
            err.to_string().contains("Unsupported secret reference"),
            "{err}"
        );
    }

    #[test]
    fn resolve_secret_ref_rejects_keyring_missing_slash() {
        let err = resolve_secret_ref(Some("keyring:foo")).unwrap_err();
        assert!(
            err.to_string()
                .contains("expected keyring:<service>/<account>"),
            "{err}"
        );
    }

    #[test]
    fn resolve_secret_ref_rejects_keyring_empty_service_or_account() {
        let err = resolve_secret_ref(Some("keyring:/acct")).unwrap_err();
        assert!(
            err.to_string().contains("service and account are required"),
            "{err}"
        );
        let err = resolve_secret_ref(Some("keyring:svc/")).unwrap_err();
        assert!(
            err.to_string().contains("service and account are required"),
            "{err}"
        );
    }

    #[test]
    fn set_secret_ref_rejects_env_writes() {
        let err = set_secret_ref("env:SOME_VAR", "value").unwrap_err();
        assert!(err.to_string().contains("Cannot write env:"), "{err}");
    }

    #[test]
    fn set_secret_ref_rejects_unsupported_reference() {
        let err = set_secret_ref("vault:foo", "value").unwrap_err();
        assert!(err.to_string().contains("Unsupported writable"), "{err}");
    }

    #[test]
    fn delete_secret_ref_false_when_unset_or_empty() {
        // No keyring interaction happens for None/empty refs — safe to assert.
        assert!(!delete_secret_ref(None).unwrap());
        assert!(!delete_secret_ref(Some("")).unwrap());
        assert!(!delete_secret_ref(Some("   ")).unwrap());
    }

    // --- secret_category_hint (the status-path label; no keychain touch) ---

    #[test]
    fn secret_category_hint_none_for_no_ref() {
        assert_eq!(secret_category_hint(None), None);
        assert_eq!(secret_category_hint(Some("")), None);
        assert_eq!(secret_category_hint(Some("   ")), None);
    }

    #[test]
    fn secret_category_hint_derives_from_prefix_only() {
        assert_eq!(
            secret_category_hint(Some("keyring:svc/acct")),
            Some("keyring")
        );
        assert_eq!(
            secret_category_hint(Some("env:OPENAI_API_KEY")),
            Some("env")
        );
        // Unknown prefixes still get a non-secret label rather than None.
        assert_eq!(secret_category_hint(Some("vault:foo")), Some("custom"));
    }

    // --- secret_store_available (benign availability probe; never prompts) ---

    #[test]
    fn secret_store_available_is_callable_without_storing_a_secret() {
        // The probe looks up a sentinel entry that is guaranteed not to exist.
        // On any OS this must return without prompting and without panicking;
        // on CI's headless Linux it should report `false` (no Secret Service).
        let _ = secret_store_available();
    }

    // --- SecretStoreError taxonomy ---

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows", feature = "linux-keyring"))]
    fn secret_store_error_classifies_keyring_variants() {
        use super::keyring_backend::from_keyring;
        use std::io;

        // NoEntry → Missing (the user never stored a key here).
        assert_eq!(
            from_keyring(keyring::Error::NoEntry),
            SecretStoreError::Missing
        );
        // NoStorageAccess (e.g. locked keyring) → Locked.
        assert!(matches!(
            from_keyring(keyring::Error::NoStorageAccess(Box::new(io::Error::other(
                "locked"
            )))),
            SecretStoreError::Locked
        ));
        // PlatformFailure (e.g. no backend on headless Linux) → Unavailable.
        assert!(matches!(
            from_keyring(keyring::Error::PlatformFailure(Box::new(io::Error::other(
                "no dbus"
            )))),
            SecretStoreError::Unavailable
        ));
        // Ambiguous (multiple matching credentials) → PermissionDenied.
        assert!(matches!(
            from_keyring(keyring::Error::Ambiguous(Vec::new())),
            SecretStoreError::PermissionDenied
        ));
        // Remaining variants collapse to Other (carrying their display string).
        assert!(matches!(
            from_keyring(keyring::Error::BadEncoding(vec![0x80])),
            SecretStoreError::Other(_)
        ));
        assert!(matches!(
            from_keyring(keyring::Error::TooLong("acct".into(), 10)),
            SecretStoreError::Other(_)
        ));
        assert!(matches!(
            from_keyring(keyring::Error::Invalid("acct".into(), "bad".into())),
            SecretStoreError::Other(_)
        ));
    }

    #[test]
    fn secret_store_error_request_mapping_keeps_missing_and_locked_soft() {
        // Missing/Locked map to Config (a local provider may simply have no
        // key); the harder failures map to Secret.
        assert!(matches!(
            SecretStoreError::Missing.to_request_error(),
            Error::Config(_)
        ));
        assert!(matches!(
            SecretStoreError::Locked.to_request_error(),
            Error::Config(_)
        ));
        assert!(matches!(
            SecretStoreError::Unavailable.to_request_error(),
            Error::Secret(_)
        ));
        assert!(matches!(
            SecretStoreError::PermissionDenied.to_request_error(),
            Error::Secret(_)
        ));
        assert!(matches!(
            SecretStoreError::Other("boom".to_string()).to_request_error(),
            Error::Secret(_)
        ));
    }

    #[test]
    fn secret_store_error_display_is_human_readable() {
        assert!(!SecretStoreError::Missing.to_string().is_empty());
        assert!(SecretStoreError::Locked.to_string().contains("locked"));
        assert!(SecretStoreError::Unavailable
            .to_string()
            .contains("secret store"));
    }

    // ─── file: backend ───────────────────────────────────────────────────────
    //
    // These exercise the real file store against a `tempfile` directory via the
    // thread-local `TEST_SECRETS_FILE` override (`test_override_secrets_file`).
    // The guard clears the override on drop so a panic before cleanup can't leak
    // it to other tests on the same thread. Thread-local (not env-var) isolation
    // lets the tests run in parallel without racing on a process-global value.

    /// Points the file store at a temp `secrets.json` for one test, clears the
    /// override on drop. Never touches the real config dir.
    fn override_secrets_file(dir: &std::path::Path) -> SecretsFileOverrideGuard {
        let mut path = dir.to_path_buf();
        path.push("secrets.json");
        test_override_secrets_file(path)
    }

    #[test]
    fn provider_api_key_ref_file_format() {
        assert_eq!(
            provider_api_key_ref_file("openrouter"),
            "file:provider/openrouter/api_key"
        );
    }

    #[test]
    fn secret_category_hint_recognizes_file_ref() {
        assert_eq!(
            secret_category_hint(Some("file:provider/or/api_key")),
            Some("file")
        );
    }

    #[test]
    fn parse_file_ref_allows_namespaced_key() {
        assert_eq!(
            parse_file_ref("file:provider/openrouter/api_key").unwrap(),
            Some("provider/openrouter/api_key")
        );
        assert_eq!(
            parse_file_ref("file:openrouter.key").unwrap(),
            Some("openrouter.key")
        );
    }

    #[test]
    fn parse_file_ref_rejects_empty_name() {
        assert!(parse_file_ref("file:").is_err());
        assert!(parse_file_ref("file:   ").is_err());
    }

    #[test]
    fn parse_file_ref_rejects_traversal() {
        // leading slash → absolute-style escape
        assert!(parse_file_ref("file:/etc/passwd").is_err());
        // `..` component
        assert!(parse_file_ref("file:../escape").is_err());
        assert!(parse_file_ref("file:provider/../api_key").is_err());
        // empty component (consecutive /)
        assert!(parse_file_ref("file:provider//api_key").is_err());
        // single dot component
        assert!(parse_file_ref("file:./secret").is_err());
    }

    #[test]
    fn parse_file_ref_rejects_unsafe_charset() {
        // space, colon, backslash, shell metacharacters all rejected
        assert!(parse_file_ref("file:my key").is_err());
        assert!(parse_file_ref("file:my:key").is_err());
        assert!(parse_file_ref("file:my\\key").is_err());
        assert!(parse_file_ref("file:my;key").is_err());
    }

    #[test]
    fn file_backend_round_trip_set_resolve_delete() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = override_secrets_file(dir.path());

        // Set → resolve returns it.
        set_secret_ref("file:provider/or/api_key", "sk-test-123").unwrap();
        assert_eq!(
            resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
            Some("sk-test-123".to_string())
        );

        // The file exists with 0600 perms on Unix.
        let mut path = dir.path().to_path_buf();
        path.push("secrets.json");
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "secrets file must be 0600, was {:o}",
                mode
            );
        }

        // Delete → resolve returns None, delete returns true (it existed).
        assert!(delete_secret_ref(Some("file:provider/or/api_key")).unwrap());
        assert_eq!(
            resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
            None
        );
        // Second delete returns false (already gone).
        assert!(!delete_secret_ref(Some("file:provider/or/api_key")).unwrap());
    }

    #[test]
    fn file_backend_persists_across_writes_and_supports_multiple_keys() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = override_secrets_file(dir.path());

        set_secret_ref("file:provider/or/api_key", "sk-or").unwrap();
        set_secret_ref("file:provider/kimi/api_key", "sk-kimi").unwrap();

        // Both present; the second write didn't clobber the first.
        assert_eq!(
            resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
            Some("sk-or".to_string())
        );
        assert_eq!(
            resolve_secret_ref(Some("file:provider/kimi/api_key")).unwrap(),
            Some("sk-kimi".to_string())
        );

        // Deleting one leaves the other intact.
        delete_secret_ref(Some("file:provider/or/api_key")).unwrap();
        assert_eq!(
            resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
            None
        );
        assert_eq!(
            resolve_secret_ref(Some("file:provider/kimi/api_key")).unwrap(),
            Some("sk-kimi".to_string())
        );
    }

    #[test]
    fn file_backend_upsert_overwrites_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = override_secrets_file(dir.path());

        set_secret_ref("file:provider/or/api_key", "old-key").unwrap();
        set_secret_ref("file:provider/or/api_key", "new-key").unwrap();
        assert_eq!(
            resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
            Some("new-key".to_string())
        );
    }

    #[test]
    fn file_backend_resolve_none_for_unknown_key() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = override_secrets_file(dir.path());

        // No file written yet — resolve returns None, not an error.
        assert_eq!(
            resolve_secret_ref(Some("file:provider/never-set/api_key")).unwrap(),
            None
        );
    }

    #[test]
    fn file_backend_empty_value_resolves_to_none() {
        // A key stored as empty string is treated as absent, mirroring the
        // keyring NoEntry → None mapping and the env-var empty filtering.
        let dir = tempfile::tempdir().unwrap();
        let _guard = override_secrets_file(dir.path());

        set_secret_ref("file:provider/empty/api_key", "").unwrap();
        assert_eq!(
            resolve_secret_ref(Some("file:provider/empty/api_key")).unwrap(),
            None
        );
    }
}
