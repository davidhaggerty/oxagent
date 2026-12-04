//! The paired-device registry: the gateway's in-memory view over the SQLite
//! `devices` table (schema v73), serving the second credential class.
//!
//! A device token is `oxd_<64 hex chars>` — 32 random bytes, hex-encoded
//! behind a self-describing prefix. The prefix lets the auth gate pick the
//! verification path without ever comparing a device token against the master
//! token, and the master-token check stays byte-for-byte what it was.
//!
//! Verification: SHA-256 the presented token, look the hex digest up in the
//! registry map. The map is the cache; the durable truth is `devices`. On a
//! cache miss (gateway restarted since the claim) one indexed read resolves
//! it and warms the map — so the steady-state auth cost is a hash plus a hash
//! map lookup, and revocation is a map removal that takes effect immediately
//! without waiting for any database write.
//!
//! Comparing digests through a map lookup leaks nothing about the preimage:
//! the digest is a one-way function of the presented token, and a truncated
//! timing read on hash-map bucket comparison reveals at most the digest's own
//! prefix — never token bytes. The master token keeps its constant-time
//! compare unchanged.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// The self-describing prefix on every device token.
pub const DEVICE_TOKEN_PREFIX: &str = "oxd_";

/// One authenticated device identity, riding the request extensions after a
/// successful device-token auth. The first slice treats device tokens as a
/// second full credential class — identity is recorded, enforcement (the
/// restricted phone delivery profile) lands with the phone surfaces that need
/// it. The field exists so those surfaces can key off it without another
/// auth-path change.
#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub name: String,
}

/// Hex-encode a device token's SHA-256 digest — the registry key and the
/// `devices.token_hash` value.
pub fn device_token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Mint a new device token + its hash. The raw token is returned exactly once
/// (in the claim response) and never persisted.
pub(crate) fn mint_device_token() -> (String, String) {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = format!(
        "{}{}",
        DEVICE_TOKEN_PREFIX,
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let hash = device_token_hash(&token);
    (token, hash)
}

/// Whether a presented key claims to be a device token. A non-device key
/// never touches the registry (and can never collide with a device token —
/// the master/API-key space has a different shape).
pub(crate) fn is_device_token(key: &str) -> bool {
    key.starts_with(DEVICE_TOKEN_PREFIX)
}

/// Minimum spacing between durable `last_seen` flushes for one device —
/// presence is advisory, so per-request database writes would be waste.
const LAST_SEEN_FLUSH_INTERVAL: Duration = Duration::from_secs(60);

/// A verified device plus the moment its credential stops being accepted.
struct LiveDevice {
    identity: DeviceIdentity,
    expires_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Default)]
pub(crate) struct DeviceRegistry {
    /// token hash → live device. Entries are added on claim (or cache-miss
    /// DB hit) and removed on revoke — a removed entry kills the token on
    /// the very next request. `std` locks: the critical sections never
    /// await, and construction happens in the sync state builder.
    by_hash: RwLock<HashMap<String, LiveDevice>>,
    /// The runtime's device service — the durable half behind the cache
    /// (cache-miss reads and presence writes). Held unbound only in unit
    /// tests that exercise the in-memory map alone.
    durable: RwLock<Option<runtime::DeviceService>>,
    /// device id → last durable `last_seen` flush, throttling the write path.
    last_flush: Mutex<HashMap<String, Instant>>,
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the durable device surface (from the state builder, which is
    /// sync).
    pub(crate) fn set_durable(&self, durable: runtime::DeviceService) {
        *self.durable.write().expect("device registry durable lock") = Some(durable);
    }

    /// Register a freshly minted device (claim path): live map entry now;
    /// the caller persists the durable row.
    pub fn register(
        &self,
        token_hash: String,
        identity: DeviceIdentity,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) {
        self.by_hash
            .write()
            .expect("device registry map lock")
            .insert(
                token_hash,
                LiveDevice {
                    identity,
                    expires_at,
                },
            );
    }

    /// Drop every mapping for one device — the Kick. The very next request
    /// with the kicked token fails auth.
    pub fn evict(&self, device_id: &str) {
        self.by_hash
            .write()
            .expect("device registry map lock")
            .retain(|_, live| live.identity.device_id != device_id);
    }

    /// Stamp a device's presence: in-memory throttle (60 s per device) gates
    /// the durable `touch` write, so a busy phone never produces a database
    /// write per request. Best-effort — errors are logged, never surfaced.
    pub(crate) async fn record_seen(&self, device_id: &str, ip: &str) {
        {
            let mut last_flush = self.last_flush.lock().expect("device seen lock");
            match last_flush.get_mut(device_id) {
                Some(at) if at.elapsed() < LAST_SEEN_FLUSH_INTERVAL => return,
                Some(at) => {
                    *at = Instant::now();
                }
                None => {
                    last_flush.insert(device_id.to_string(), Instant::now());
                }
            }
        }
        let Some(durable) = self
            .durable
            .read()
            .expect("device registry durable lock")
            .clone()
        else {
            return;
        };
        if let Err(error) = durable.touch(device_id, Some(ip)).await {
            tracing::debug!(device_id, error = %error, "device last-seen write failed");
        }
    }

    /// Resolve a device token to its live identity: cache first, then one
    /// durable read to warm the cache (the post-restart case). A revoked or
    /// unknown token resolves to `None`; a failed lookup is an error, never
    /// a silent "unpaired" — a database hiccup must answer 5xx, not strip a
    /// live device of its credential class.
    pub async fn verify(&self, token: &str) -> shared::error::Result<Option<DeviceIdentity>> {
        let hash = device_token_hash(token);
        if let Some(live) = self
            .by_hash
            .read()
            .expect("device registry map lock")
            .get(&hash)
        {
            return Ok(device_token_live(live.expires_at).then(|| live.identity.clone()));
        }
        let Some(durable) = self
            .durable
            .read()
            .expect("device registry durable lock")
            .clone()
        else {
            return Ok(None);
        };
        let Some(record) = durable.find_by_token_hash(&hash).await.map_err(|error| {
            shared::Error::Gateway(format!("device token lookup failed: {error}"))
        })?
        else {
            return Ok(None);
        };
        let expires_at = device_token_expiry(&record.created_at);
        if !record_is_live(&record, chrono::Utc::now()) {
            return Ok(None);
        }
        let identity = DeviceIdentity {
            device_id: record.device_id,
            name: record.name,
        };
        self.by_hash
            .write()
            .expect("device registry map lock")
            .insert(
                hash,
                LiveDevice {
                    identity: identity.clone(),
                    expires_at,
                },
            );
        Ok(Some(identity))
    }
}

/// How long a paired device's credential stays accepted. A device token is a
/// bearer credential on a phone; bounding its lifetime means a leaked one stops
/// working on its own instead of waiting for the operator to notice and kick it.
/// Ninety days is long enough that a working companion never re-pairs mid-project.
pub(crate) const DEVICE_TOKEN_TTL_DAYS: i64 = 90;

/// When a device minted at `created_at` stops being accepted.
pub(crate) fn device_token_expiry(
    created_at: &chrono::DateTime<chrono::Utc>,
) -> chrono::DateTime<chrono::Utc> {
    *created_at + chrono::Duration::days(DEVICE_TOKEN_TTL_DAYS)
}

/// Whether a durable row's credential is still accepted: not revoked, and
/// inside its lifetime. The single predicate every consumer (auth, the browser
/// shell's availability check) must agree on.
pub(crate) fn record_is_live(
    record: &runtime::memory::DeviceRecord,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    record.revoked_at.is_none() && device_token_expiry(&record.created_at) > now
}

fn device_token_live(expires_at: chrono::DateTime<chrono::Utc>) -> bool {
    expires_at > chrono::Utc::now()
}

/// Pairing is armed for one short, single-use claim at a time.
pub(crate) const CLAIM_CODE_TTL_SECONDS: u64 = 120;
const CLAIM_CODE_TTL: Duration = Duration::from_secs(CLAIM_CODE_TTL_SECONDS);

struct PendingClaim {
    id: uuid::Uuid,
    hash: String,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct ClaimCodes {
    pending: Mutex<Option<PendingClaim>>,
}

impl ClaimCodes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the raw code once, alongside a non-secret handle for cancellation.
    pub fn issue(&self) -> (uuid::Uuid, String) {
        use rand::Rng;
        let mut pending = self.pending.lock().expect("claim codes lock");
        loop {
            let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
            let hash = device_token_hash(&code);
            if pending.as_ref().is_some_and(|claim| claim.hash == hash) {
                continue;
            }
            let id = uuid::Uuid::new_v4();
            *pending = Some(PendingClaim {
                id,
                hash,
                expires: Instant::now() + CLAIM_CODE_TTL,
            });
            return (id, code);
        }
    }

    pub fn cancel(&self, id: uuid::Uuid) {
        let mut pending = self.pending.lock().expect("claim codes lock");
        if pending.as_ref().is_some_and(|claim| claim.id == id) {
            *pending = None;
        }
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.pending
            .lock()
            .expect("claim codes lock")
            .as_ref()
            .is_some_and(|claim| claim.expires > Instant::now())
    }

    /// Wrong, expired, canceled, or already used all return no claim.
    pub fn consume(&self, code: &str) -> Option<uuid::Uuid> {
        let hash = device_token_hash(code.trim());
        let mut pending = self.pending.lock().expect("claim codes lock");
        if pending
            .as_ref()
            .is_some_and(|claim| claim.expires <= Instant::now())
        {
            *pending = None;
        }
        let matches = pending.as_ref().is_some_and(|claim| {
            claim
                .hash
                .bytes()
                .zip(hash.bytes())
                .fold(0u8, |diff, (a, b)| diff | (a ^ b))
                == 0
        });
        matches.then(|| pending.take().expect("matched pending claim").id)
    }
}

/// Per-peer failure throttle for the unauthenticated claim route: 5 failed
/// claims per window from one address, then the route stays shut for that
/// address until the window rolls. Successes never count.
const CLAIM_MAX_FAILURES: u32 = 5;
const CLAIM_FAILURE_WINDOW: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct ClaimRateLimiter {
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl ClaimRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this peer may attempt a claim right now.
    pub fn allows(&self, peer: IpAddr) -> bool {
        let mut failures = self.failures.lock().expect("claim limiter lock");
        failures.retain(|_, (_, window_start)| window_start.elapsed() < CLAIM_FAILURE_WINDOW);
        failures
            .get(&peer)
            .is_none_or(|(count, _)| *count < CLAIM_MAX_FAILURES)
    }

    pub fn record_failure(&self, peer: IpAddr) {
        let mut failures = self.failures.lock().expect("claim limiter lock");
        let entry = failures.entry(peer).or_insert((0, Instant::now()));
        entry.0 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_armed_claim_can_be_used() {
        let claims = ClaimCodes::new();
        assert_eq!(claims.consume("123456"), None);
        let (old_id, old_code) = claims.issue();
        let (current_id, current_code) = claims.issue();
        claims.cancel(old_id);
        assert_eq!(claims.consume(&old_code), None);
        assert_eq!(claims.consume(&current_code), Some(current_id));
        assert_eq!(claims.consume(&current_code), None);

        let (id, code) = claims.issue();
        claims.cancel(id);
        assert_eq!(claims.consume(&code), None);

        let (_, code) = claims.issue();
        assert!(claims.is_armed());
        claims.pending.lock().unwrap().as_mut().unwrap().expires = Instant::now();
        assert!(!claims.is_armed());
        assert_eq!(claims.consume(&code), None);
    }

    #[tokio::test]
    async fn minted_tokens_round_trip_through_the_registry() {
        let registry = DeviceRegistry::new();
        let (token, hash) = mint_device_token();
        assert!(is_device_token(&token));
        assert!(!is_device_token("some-master-token"));
        assert_eq!(token.len(), DEVICE_TOKEN_PREFIX.len() + 64);

        assert!(
            registry.verify(&token).await.unwrap().is_none(),
            "unregistered"
        );
        registry.register(
            hash,
            DeviceIdentity {
                device_id: "dev-1".into(),
                name: "Phone".into(),
            },
            chrono::Utc::now() + chrono::Duration::days(1),
        );
        let identity = registry.verify(&token).await.unwrap().expect("registered");
        assert_eq!(identity.device_id, "dev-1");

        registry.evict("dev-1");
        assert!(registry.verify(&token).await.unwrap().is_none(), "kicked");
    }

    /// The gateway-restart path: the in-memory map is empty, but the durable
    /// `devices` row resolves the token and warms the cache.
    #[tokio::test]
    async fn cache_miss_resolves_from_the_durable_row() {
        use runtime::memory::DeviceRecord;

        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(runtime::memory::Store::from(
            runtime::memory::Memory::load_persistent(dir.path().join("devices.db"))
                .await
                .unwrap(),
        ));
        let registry = DeviceRegistry::new();
        registry.set_durable(runtime::DeviceService::from_store(std::sync::Arc::clone(
            &store,
        )));

        let (token, hash) = mint_device_token();
        store
            .record_device(DeviceRecord {
                device_id: "dev-9".to_string(),
                name: "Phone".to_string(),
                token_hash: hash,
                created_at: chrono::Utc::now(),
                last_seen_at: None,
                last_ip: None,
                revoked_at: None,
            })
            .await
            .unwrap();

        let identity = registry
            .verify(&token)
            .await
            .unwrap()
            .expect("durable row resolves");
        assert_eq!(identity.device_id, "dev-9");

        // A kicked (revoked) row stops resolving even from the durable path.
        assert!(store.revoke_device("dev-9").await.unwrap());
        registry.evict("dev-9");
        assert!(registry.verify(&token).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn wrong_token_never_verifies() {
        let registry = DeviceRegistry::new();
        let (token, hash) = mint_device_token();
        registry.register(
            hash,
            DeviceIdentity {
                device_id: "dev-1".into(),
                name: "Phone".into(),
            },
            chrono::Utc::now() + chrono::Duration::days(1),
        );
        let (other, _) = mint_device_token();
        assert!(registry.verify(&other).await.unwrap().is_none());
        assert!(registry.verify(&token).await.unwrap().is_some());
    }

    /// A credential past its lifetime stops authenticating even though the row
    /// is not revoked: the durable path is the authority after a restart.
    #[tokio::test]
    async fn an_expired_device_token_is_refused() {
        use runtime::memory::DeviceRecord;

        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(runtime::memory::Store::from(
            runtime::memory::Memory::load_persistent(dir.path().join("devices.db"))
                .await
                .unwrap(),
        ));
        let registry = DeviceRegistry::new();
        registry.set_durable(runtime::DeviceService::from_store(std::sync::Arc::clone(
            &store,
        )));

        let (token, hash) = mint_device_token();
        let created_at = chrono::Utc::now() - chrono::Duration::days(DEVICE_TOKEN_TTL_DAYS + 1);
        store
            .record_device(DeviceRecord {
                device_id: "dev-old".to_string(),
                name: "Phone".to_string(),
                token_hash: hash,
                created_at,
                last_seen_at: None,
                last_ip: None,
                revoked_at: None,
            })
            .await
            .unwrap();

        assert!(
            registry.verify(&token).await.unwrap().is_none(),
            "a token past its lifetime must not authenticate"
        );

        let mut records = store.list_devices().await.unwrap();
        let record = records.remove(0);
        assert!(!record_is_live(&record, chrono::Utc::now()));
        assert!(record_is_live(
            &record,
            created_at + chrono::Duration::days(1)
        ));
    }

    /// The cache path carries its own deadline, so a long-running gateway
    /// expires devices without needing a restart to notice.
    #[tokio::test]
    async fn a_cached_device_expires_without_a_restart() {
        let registry = DeviceRegistry::new();
        let (token, hash) = mint_device_token();
        registry.register(
            hash,
            DeviceIdentity {
                device_id: "dev-1".into(),
                name: "Phone".into(),
            },
            chrono::Utc::now() - chrono::Duration::seconds(1),
        );
        assert!(registry.verify(&token).await.unwrap().is_none());
    }
}
