//! Swarm Crews service — the typed boundary behind the gateway's
//! `/api/v1/swarm-presets*` routes and the desktop Swarm-modal Crews fieldset.
//!
//! A Crew is a named, saved swarm launch configuration: the worker roster with
//! per-worker thinking levels, worker slots, and the launch dials the swarm
//! modal owns. Crews are **global** (gateway-backed), not per-session — the
//! per-session localStorage knobs stay the mutable current state a Crew loads
//! into. The planner (Big Brain) is deliberately NOT frozen; it resolves live
//! at launch, so a Crew survives a deleted or replaced profile.

use std::sync::Arc;

use memory::Store;
use shared::error::{Error, Result};
use shared::swarm::SwarmPresetPayload;

/// One saved Crew as the service hands it to adapters: the row identity plus
/// the validated typed payload.
#[derive(Debug, Clone)]
pub struct SwarmPresetRecord {
    pub id: String,
    pub name: String,
    pub payload: SwarmPresetPayload,
    pub created_at: String,
    pub updated_at: String,
}

/// The Crews service. Config-free: nothing here needs an [`ArcSwap`]. The
/// store owns the durable rows; this type owns validation + upsert-by-name
/// semantics + id minting, so the gateway and (future) CLI stay dumb.
#[derive(Clone)]
pub struct SwarmPresetsService {
    store: Arc<Store>,
}

impl SwarmPresetsService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    fn record_from_row(row: memory::sqlite::SwarmPresetRow) -> Result<SwarmPresetRecord> {
        let payload = serde_json::from_str::<SwarmPresetPayload>(&row.payload_json)
            .map_err(|e| Error::Memory(format!("parse Crew payload for '{}': {e}", row.name)))?;
        Ok(SwarmPresetRecord {
            id: row.id,
            name: row.name,
            payload,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }

    /// All Crews, name-sorted. Payloads are already validated at write time;
    /// a corrupt row's parse error surfaces loudly rather than being skipped.
    pub async fn list(&self) -> Result<Vec<SwarmPresetRecord>> {
        let rows = self.store.list_swarm_presets().await?;
        rows.into_iter().map(Self::record_from_row).collect()
    }

    /// One Crew by id (or by name when `name` is supplied — the CLI
    /// convenience shape). `None` when no Crew matches.
    pub async fn get(&self, id: &str, name: Option<&str>) -> Result<Option<SwarmPresetRecord>> {
        let Some(row) = self.store.get_swarm_preset(id, name).await? else {
            return Ok(None);
        };
        Ok(Some(Self::record_from_row(row)?))
    }

    /// Save (upsert by name) a Crew. The payload is validated **before** any
    /// write — the full-access/unattended pairing rule and the
    /// thinking-keys-⊆-roster rule fail loudly here, not silently at launch.
    /// Returns the record as stored (a fresh id on insert, the existing row
    /// otherwise).
    pub async fn save(&self, name: &str, payload: SwarmPresetPayload) -> Result<SwarmPresetRecord> {
        payload.validate()?;
        if name.trim().is_empty() {
            return Err(Error::Config("Crew name must not be empty".to_string()));
        }
        let id = match self.get(name, Some(name)).await? {
            Some(existing) => existing.id,
            None => uuid::Uuid::new_v4().to_string(),
        };
        let payload_json = serde_json::to_string(&payload)
            .map_err(|e| Error::Memory(format!("serialize Crew payload: {e}")))?;
        self.store
            .upsert_swarm_preset(&id, name, &payload_json)
            .await?;
        let row = self
            .store
            .get_swarm_preset(&id, None)
            .await?
            .ok_or_else(|| Error::Memory("Crew row vanished after upsert".to_string()))?;
        Self::record_from_row(row)
    }

    /// Delete a Crew by id (or by name when `name` is supplied). Deleting a
    /// missing Crew is a no-op (idempotent), matching the store's DELETE.
    pub async fn delete(&self, id: &str, name: Option<&str>) -> Result<()> {
        self.store.delete_swarm_preset(id, name).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn payload() -> SwarmPresetPayload {
        SwarmPresetPayload {
            workers: vec!["grug".to_string()],
            worker_reasoning: HashMap::from([(
                "grug".to_string(),
                shared::types::ReasoningEffort::High,
            )]),
            worker_count: 3,
            approval_policy: "prompt".to_string(),
            child_sandbox: None,
            apply_policy: "agent".to_string(),
            child_channel: true,
        }
    }

    async fn service() -> (tempfile::TempDir, SwarmPresetsService) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        (dir, SwarmPresetsService::from_store(store))
    }

    #[tokio::test]
    async fn save_round_trips_the_payload_and_get_finds_it_by_id_and_name() {
        let (_dir, service) = service().await;
        let saved = service.save("research crew", payload()).await.unwrap();
        assert_eq!(saved.name, "research crew");
        assert_eq!(
            saved.payload.worker_reasoning["grug"],
            shared::types::ReasoningEffort::High
        );

        let by_id = service.get(&saved.id, None).await.unwrap().unwrap();
        assert_eq!(by_id.payload, payload());
        let by_name = service
            .get("", Some("research crew"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(by_name.id, saved.id);

        let listed = service.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, saved.id);
    }

    #[tokio::test]
    async fn save_on_an_existing_name_upserts_the_same_row() {
        let (_dir, service) = service().await;
        let first = service.save("crew", payload()).await.unwrap();
        let mut next = payload();
        next.worker_count = 5;
        let second = service.save("crew", next).await.unwrap();
        assert_eq!(second.id, first.id, "upsert keeps the row identity");
        assert_eq!(second.created_at, first.created_at);
        let listed = service.list().await.unwrap();
        assert_eq!(listed.len(), 1, "no duplicate row per name");
        assert_eq!(listed[0].payload.worker_count, 5);
    }

    #[tokio::test]
    async fn save_rejects_an_invalid_payload_before_any_write() {
        let (_dir, service) = service().await;
        // The launch rule enforced at save time: full-access children compose
        // only with YOLO approval mode.
        let mut armed = payload();
        armed.child_sandbox = Some("full-access".to_string());
        let error = service.save("too hot", armed).await.unwrap_err();
        assert!(error.to_string().contains("unattended"), "{error}");
        // A thinking level naming a non-roster worker is rejected too.
        let mut stranger = payload();
        stranger.worker_reasoning =
            HashMap::from([("ghost".to_string(), shared::types::ReasoningEffort::Low)]);
        assert!(service.save("stranger levels", stranger).await.is_err());
        assert!(
            service.list().await.unwrap().is_empty(),
            "no row was written"
        );
    }

    #[tokio::test]
    async fn delete_is_idempotent_and_the_name_variant_works() {
        let (_dir, service) = service().await;
        let saved = service.save("crew", payload()).await.unwrap();
        service.delete(&saved.id, None).await.unwrap();
        service.delete(&saved.id, None).await.unwrap();
        assert!(service.get(&saved.id, None).await.unwrap().is_none());
        service.save("crew", payload()).await.unwrap();
        service.delete("", Some("crew")).await.unwrap();
        assert!(service.list().await.unwrap().is_empty());
    }
}
