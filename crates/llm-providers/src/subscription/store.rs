//! The on-disk credential record and its store.
//!
//! One file per sign-in under the OxAgent config dir, mirroring the `file:`
//! secret store's location rules (including the `OXAGENT_CONFIG_DIR` override)
//! so credentials live where an operator already expects operator state.
//!
//! Two properties this module exists to guarantee:
//!
//! 1. **The file is never briefly world-readable.** The record is written to a
//!    sibling temp file created `0600`, then renamed over the target, so the
//!    secret is never present at a wider mode than its final one.
//! 2. **A record never prints its tokens.** `Debug` is implemented by hand to
//!    redact them, because the natural way to debug a sign-in problem is to log
//!    the struct that holds them.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};
use std::path::{Path, PathBuf};

use super::claims::SignatureVerification;

/// Directory under the config dir that holds ChatGPT credentials.
const CREDENTIAL_DIR_NAME: &str = "chatgpt";
/// The credential record itself.
const CREDENTIALS_FILE: &str = "credentials.json";
/// The per-host identifier, persisted once and reused across sign-ins.
const HOST_ID_FILE: &str = "host_id.txt";
const REGISTRATION_FILE: &str = "registration.json";

/// Refresh this long before the access token actually expires, so a request
/// never starts with a token that dies mid-flight.
pub const DEFAULT_REFRESH_SKEW_SECONDS: u64 = 300;

/// One authorized ChatGPT account.
#[derive(Clone, Serialize, Deserialize)]
pub struct CredentialRecord {
    /// Account email from the validated ID token. Display only.
    #[serde(default)]
    pub email: Option<String>,
    /// Token issuer.
    #[serde(default)]
    pub issuer: Option<String>,
    /// Stable account identity (`sub`).
    #[serde(default)]
    pub subject: Option<String>,
    /// The **issued** client id (`oaiapp_…`) — never `dynamic_agent_client`.
    pub client_id: String,
    /// The host this credential was minted for.
    pub ext_agent_host_id: String,
    #[serde(default)]
    pub id_token: Option<String>,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    /// Lifetime of `access_token` in seconds, as reported by the token
    /// endpoint. Kept alongside `saved_at` rather than as an absolute expiry so
    /// the file matches the shape the flow's documentation prescribes.
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub scopes: Vec<String>,
    pub saved_at: DateTime<Utc>,
    /// Assurance level of this record's identity check.
    #[serde(default)]
    pub signature_verification: SignatureVerification,
}

impl CredentialRecord {
    /// Absolute expiry of the access token, when the lifetime was reported.
    pub fn access_token_expires_at(&self) -> Option<DateTime<Utc>> {
        self.expires_in
            .and_then(|seconds| i64::try_from(seconds).ok())
            .map(|seconds| self.saved_at + Duration::seconds(seconds))
    }

    /// Whether the access token must be refreshed before use. A record with no
    /// reported lifetime is treated as needing a refresh: acting on a token
    /// whose expiry is unknown risks a mid-request failure.
    pub(crate) fn needs_refresh(&self, skew_seconds: u64) -> bool {
        let skew = i64::try_from(skew_seconds).unwrap_or(i64::MAX);
        match self.access_token_expires_at() {
            Some(expires_at) => Utc::now() + Duration::seconds(skew) >= expires_at,
            None => true,
        }
    }

    /// Whether a refresh is even possible — a record without a refresh token
    /// can only be repaired by signing in again.
    pub fn can_refresh(&self) -> bool {
        self.refresh_token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
    }

    /// Whether the granted scopes include the ChatGPT-plan permission. A token
    /// without it authenticates the user but cannot use their plan, so a
    /// request would be refused rather than billed.
    pub fn has_plan_scope(&self) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope == super::flow::PLAN_SCOPE)
    }
}

/// The verified account and client that can sign in again on this host.
#[derive(Serialize, Deserialize)]
pub struct SavedRegistration {
    pub client_id: String,
    host_id: String,
    subject: String,
}

impl SavedRegistration {
    fn from_record(record: &CredentialRecord) -> Option<Self> {
        let subject = record.subject.as_ref().filter(|value| !value.is_empty())?;
        if record.signature_verification != SignatureVerification::Verified
            || !record.client_id.starts_with("oaiapp_")
        {
            return None;
        }
        Some(Self {
            client_id: record.client_id.clone(),
            host_id: record.ext_agent_host_id.clone(),
            subject: subject.clone(),
        })
    }

    pub fn validate(&self, record: &CredentialRecord) -> Result<()> {
        if record.client_id != self.client_id
            || record.ext_agent_host_id != self.host_id
            || record.subject.as_deref() != Some(self.subject.as_str())
        {
            return Err(Error::Config(
                "ChatGPT returned a different account or registration for this sign-in".into(),
            ));
        }
        Ok(())
    }
}

/// Redaction stand-in for the token fields.
struct Redacted;

impl std::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl std::fmt::Debug for CredentialRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Hand-written so `{:?}` on a credential is safe to log. Every
        // non-secret field stays visible; the three credentials are replaced.
        f.debug_struct("CredentialRecord")
            .field("email", &self.email)
            .field("issuer", &self.issuer)
            .field("subject", &self.subject)
            .field("client_id", &self.client_id)
            .field("ext_agent_host_id", &self.ext_agent_host_id)
            .field("id_token", &Redacted)
            .field("access_token", &Redacted)
            .field("refresh_token", &Redacted)
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("scopes", &self.scopes)
            .field("saved_at", &self.saved_at)
            .field("signature_verification", &self.signature_verification)
            .finish()
    }
}

/// Credential storage rooted at one directory.
///
/// The directory is a field rather than a global so tests (and any caller that
/// wants isolation) can point the store at a temp directory without touching
/// process-wide environment state.
#[derive(Debug, Clone)]
pub struct CredentialStore {
    dir: PathBuf,
}

impl CredentialStore {
    /// A store rooted at `dir`.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The default store: the OxAgent config dir plus `chatgpt`.
    ///
    /// Mirrors the `file:` secret store's resolution, including the
    /// `OXAGENT_CONFIG_DIR` override, so credentials follow the same rules as
    /// every other piece of operator state.
    pub fn default_location() -> Result<Self> {
        let base = match std::env::var_os("OXAGENT_CONFIG_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => {
                let mut path = dirs::config_dir().ok_or_else(|| {
                    Error::Config("Could not determine config directory".to_string())
                })?;
                path.push("oxagent");
                path
            }
        };
        Ok(Self::at(base.join(CREDENTIAL_DIR_NAME)))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn credentials_path(&self) -> PathBuf {
        self.dir.join(CREDENTIALS_FILE)
    }

    pub fn host_id_path(&self) -> PathBuf {
        self.dir.join(HOST_ID_FILE)
    }

    /// Ensure the directory exists, owner-only on Unix.
    fn ensure_dir(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // Best-effort: a pre-existing directory keeps its mode rather than
            // being silently re-scoped.
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    /// Read the stored credential, if any.
    pub fn load(&self) -> Result<Option<CredentialRecord>> {
        let path = self.credentials_path();
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(|error| {
                Error::Config(format!(
                    "credential file at {} is not readable as JSON: {error}",
                    path.display()
                ))
            })?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Write the credential atomically, owner-only.
    pub fn save(&self, record: &CredentialRecord) -> Result<()> {
        self.ensure_dir()?;
        let path = self.credentials_path();
        let temp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(record)?;
        write_owner_only(&temp, &bytes)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    /// Use the active account or, after sign-out, its saved registration.
    pub fn registration(
        &self,
        host_id: &str,
        active: Option<&CredentialRecord>,
    ) -> Result<Option<SavedRegistration>> {
        let saved = match active {
            Some(record) => SavedRegistration::from_record(record),
            None => match std::fs::read(self.dir.join(REGISTRATION_FILE)) {
                Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(|error| {
                    Error::Config(format!(
                        "ChatGPT registration is not readable as JSON: {error}"
                    ))
                })?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            },
        };
        Ok(saved.filter(|registration| registration.host_id == host_id))
    }

    /// Save the verified registration before removing all locally stored tokens.
    pub fn delete(&self) -> Result<bool> {
        if let Ok(Some(record)) = self.load() {
            if let Some(registration) = SavedRegistration::from_record(&record) {
                let bytes = serde_json::to_vec(&registration)?;
                let temp = self
                    .dir
                    .join(format!("registration-{}.tmp", uuid::Uuid::new_v4()));
                let result = write_owner_only(&temp, &bytes).and_then(|()| {
                    std::fs::rename(&temp, self.dir.join(REGISTRATION_FILE)).map_err(Error::from)
                });
                if result.is_err() {
                    let _ = std::fs::remove_file(&temp);
                }
                result?;
            }
        }
        match std::fs::remove_file(self.credentials_path()) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// The host's stable identifier, created on first use.
    ///
    /// The flow requires a value chosen *before* the first sign-in and reused
    /// for the host's whole life, distinct from the client id, and opaque —
    /// no email, user id, or other identifying value. `urn:uuid:` is the
    /// documented supported format.
    pub fn load_or_create_host_id(&self) -> Result<String> {
        let path = self.host_id_path();
        if let Ok(existing) = std::fs::read_to_string(&path) {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        self.ensure_dir()?;
        let value = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        write_owner_only(&path, value.as_bytes())?;
        Ok(value)
    }
}

/// Write `bytes` to `path` with mode `0600` on Unix, created under that mode
/// rather than widened-then-narrowed.
fn write_owner_only(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // Windows has no POSIX mode bits; the file inherits the config dir's
        // ACL, which is the platform's answer to the same question.
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(saved_at: DateTime<Utc>, expires_in: Option<u64>) -> CredentialRecord {
        CredentialRecord {
            email: Some("operator@example.com".to_string()),
            issuer: Some(super::super::claims::ISSUER.to_string()),
            subject: Some("user-123".to_string()),
            client_id: "oaiapp_abc".to_string(),
            ext_agent_host_id: "urn:uuid:host".to_string(),
            id_token: Some("header.payload.signature".to_string()),
            access_token: "access-token-value".to_string(),
            refresh_token: Some("refresh-token-value".to_string()),
            token_type: Some("Bearer".to_string()),
            expires_in,
            scopes: vec![
                super::super::flow::PLAN_SCOPE.to_string(),
                "offline_access".to_string(),
            ],
            saved_at,
            signature_verification: SignatureVerification::NotPerformed,
        }
    }

    #[test]
    fn a_saved_record_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        let original = record(Utc::now(), Some(3600));
        store.save(&original).unwrap();

        let loaded = store.load().unwrap().expect("record should load");
        assert_eq!(loaded.client_id, "oaiapp_abc");
        assert_eq!(loaded.access_token, "access-token-value");
        assert_eq!(loaded.refresh_token.as_deref(), Some("refresh-token-value"));
        assert_eq!(loaded.scopes, original.scopes);
        assert!(loaded.has_plan_scope());
        // RFC3339 survives the round trip at second resolution.
        assert_eq!(loaded.saved_at.timestamp(), original.saved_at.timestamp());
    }

    #[test]
    fn sign_out_preserves_registration_without_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        let mut original = record(Utc::now(), Some(3600));
        original.ext_agent_host_id = store.load_or_create_host_id().unwrap();
        original.signature_verification = SignatureVerification::Verified;
        store.save(&original).unwrap();

        assert!(store.delete().unwrap());
        assert!(store.load().unwrap().is_none());
        let registration = std::fs::read_to_string(dir.path().join("registration.json")).unwrap();
        assert!(registration.contains(&original.client_id));
        assert!(!registration.contains(&original.access_token));
        assert!(!registration.contains(original.refresh_token.as_deref().unwrap()));
        assert!(!registration.contains(original.id_token.as_deref().unwrap()));
        let remembered = store
            .registration(&original.ext_agent_host_id, None)
            .unwrap()
            .unwrap();
        assert_eq!(remembered.client_id, original.client_id);
        remembered.validate(&original).unwrap();
        let mut different = original;
        different.subject = Some("another-account".into());
        assert!(remembered.validate(&different).is_err());
        assert!(store.registration("another-host", None).unwrap().is_none());
    }

    #[test]
    fn a_missing_record_reads_as_none_rather_than_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        assert!(store.load().unwrap().is_none());
        assert!(!store.delete().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn the_credential_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        store.save(&record(Utc::now(), Some(3600))).unwrap();
        let mode = std::fs::metadata(store.credentials_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "credential file mode was {mode:o}");
    }

    #[cfg(unix)]
    #[test]
    fn no_temp_file_is_left_behind_by_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        store.save(&record(Utc::now(), Some(3600))).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn debug_redacts_every_token() {
        let rendered = format!("{:?}", record(Utc::now(), Some(3600)));
        // The non-secret fields are what make a debug line useful.
        assert!(rendered.contains("oaiapp_abc"));
        assert!(rendered.contains("operator@example.com"));
        // The credentials are what make it dangerous.
        assert!(!rendered.contains("access-token-value"));
        assert!(!rendered.contains("refresh-token-value"));
        assert!(!rendered.contains("header.payload.signature"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn refresh_is_due_inside_the_skew_window_and_not_before() {
        // Freshly saved with an hour of life: not due.
        let fresh = record(Utc::now(), Some(3600));
        assert!(!fresh.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS));

        // Saved 55 minutes ago with an hour of life: inside the 5-minute skew.
        let nearly_expired = record(Utc::now() - Duration::minutes(55), Some(3600));
        assert!(nearly_expired.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS));

        // Already expired.
        let expired = record(Utc::now() - Duration::hours(2), Some(3600));
        assert!(expired.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS));
    }

    #[test]
    fn an_unreported_lifetime_is_treated_as_needing_refresh() {
        // Acting on a token whose expiry is unknown risks a mid-request
        // failure, so "unknown" must read as "refresh", not as "fine".
        let unknown = record(Utc::now(), None);
        assert!(unknown.access_token_expires_at().is_none());
        assert!(unknown.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS));
    }

    #[test]
    fn a_record_without_a_refresh_token_cannot_refresh() {
        let mut value = record(Utc::now(), Some(3600));
        assert!(value.can_refresh());
        value.refresh_token = None;
        assert!(!value.can_refresh());
        value.refresh_token = Some(String::new());
        assert!(!value.can_refresh());
    }

    #[test]
    fn a_missing_plan_scope_is_detectable() {
        let mut value = record(Utc::now(), Some(3600));
        assert!(value.has_plan_scope());
        value.scopes = vec!["openid".to_string(), "offline_access".to_string()];
        assert!(!value.has_plan_scope());
    }

    #[test]
    fn the_host_id_is_stable_across_calls_and_distinct_per_host() {
        let first_dir = tempfile::tempdir().unwrap();
        let first = CredentialStore::at(first_dir.path());
        let created = first.load_or_create_host_id().unwrap();
        assert_eq!(first.load_or_create_host_id().unwrap(), created);
        assert!(created.starts_with("urn:uuid:"));

        let second_dir = tempfile::tempdir().unwrap();
        let second = CredentialStore::at(second_dir.path());
        assert_ne!(second.load_or_create_host_id().unwrap(), created);
    }

    #[test]
    fn a_corrupt_credential_file_reports_rather_than_looking_absent() {
        // A truncated write must not read as "never signed in" — that would
        // send an operator through a whole sign-in to fix a JSON error.
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        std::fs::write(store.credentials_path(), b"{ not json").unwrap();
        assert!(store.load().is_err());
    }
}
