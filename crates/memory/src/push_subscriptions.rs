//! Web-push subscriptions (schema v74): the `Memory` view over the SQLite
//! `push_subscriptions` table. The gateway stores browser push endpoints here
//! at subscribe time, sends through them on run-terminal/approval-pending
//! triggers, and prunes rows the push service reports gone.

use super::*;

impl Memory {
    pub async fn upsert_push_subscription(&self, record: PushSubscriptionRecord) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.upsert_push_subscription(&record))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_push_subscriptions(&self) -> Result<Vec<PushSubscriptionRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_push_subscriptions())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_push_subscription(&self, endpoint: &str) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(false);
        };
        let endpoint = endpoint.to_string();
        spawn_blocking(move || store.delete_push_subscription(&endpoint))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn touch_push_subscription(
        &self,
        endpoint: &str,
        pushed_at: Timestamp,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let endpoint = endpoint.to_string();
        spawn_blocking(move || store.touch_push_subscription(&endpoint, &pushed_at))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_push_subscriptions_for_device(&self, device_id: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let device_id = device_id.to_string();
        spawn_blocking(move || store.delete_push_subscriptions_for_device(&device_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
