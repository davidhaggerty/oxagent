//! Paired devices (schema v73): the `Memory` view over the SQLite `devices`
//! table. The gateway mints a device token at claim time, stores only its
//! SHA-256 hash here, and consults this table on requests that authenticate
//! with a device token.

use super::*;

impl Memory {
    pub async fn record_device(&self, device: DeviceRecord) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.record_device(&device))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_devices(&self) -> Result<Vec<DeviceRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_devices())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The live device a token hash belongs to, if any. The cache-miss path of
    /// the gateway's device registry — one indexed read per unseen token only.
    pub async fn find_device_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<DeviceRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let token_hash = token_hash.to_string();
        spawn_blocking(move || store.find_device_by_token_hash(&token_hash))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Soft-revoke one device; returns whether a live row was revoked.
    pub async fn revoke_device(&self, device_id: &str) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(false);
        };
        let device_id = device_id.to_string();
        spawn_blocking(move || store.revoke_device(&device_id, &chrono::Utc::now()))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Drop every revoked device row (the device list's Clear control).
    /// Returns how many rows went away; live devices are never touched.
    pub async fn purge_revoked_devices(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.purge_revoked_devices())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Best-effort presence stamp — a failed touch never fails the request
    /// that produced it.
    pub async fn touch_device(&self, device_id: &str, last_ip: Option<&str>) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let device_id = device_id.to_string();
        let last_ip = last_ip.map(str::to_string);
        spawn_blocking(move || {
            store.touch_device(&device_id, &chrono::Utc::now(), last_ip.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
