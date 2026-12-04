//! Web-push subscription persistence (schema v74): one row per browser push
//! endpoint, keyed by the endpoint URL (a browser re-subscription to the same
//! push service replaces its row). The `p256dh`/`auth` secrets are the
//! browser-generated payload-encryption keys — usable only for payloads this
//! gateway encrypts, never for anything else.

use super::*;

impl SqliteMemoryStore {
    pub fn upsert_push_subscription(&self, record: &PushSubscriptionRecord) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_push_subscription", &[]),
            params![
                &record.endpoint,
                &record.device_id,
                &record.p256dh,
                &record.auth,
                &record.user_agent,
                timestamp_string(&record.created_at),
                record.last_push_at.as_ref().map(timestamp_string),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn list_push_subscriptions(&self) -> Result<Vec<PushSubscriptionRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_push_subscriptions", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], row_from_push_subscription)
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    /// Drop one endpoint. Returns whether a row existed — a push that came
    /// back 404/410 (the browser expired or replaced the subscription) uses
    /// this to prune itself; `false` is a race with another sender, not an
    /// error.
    pub fn delete_push_subscription(&self, endpoint: &str) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(&sql("delete_push_subscription", &[]), params![endpoint])
            .map_err(sqlite_err)?;
        Ok(deleted > 0)
    }

    pub fn touch_push_subscription(
        &self,
        endpoint: &str,
        pushed_at: &chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("touch_push_subscription", &[]),
            params![endpoint, timestamp_string(pushed_at)],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Kick-side hygiene: a device's subscriptions die with its credential.
    /// Returns how many rows went with it.
    pub fn delete_push_subscriptions_for_device(&self, device_id: &str) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("delete_push_subscriptions_for_device", &[]),
            params![device_id],
        )
        .map_err(sqlite_err)
    }
}

fn row_from_push_subscription(row: &rusqlite::Row<'_>) -> rusqlite::Result<PushSubscriptionRecord> {
    Ok(PushSubscriptionRecord {
        endpoint: row.get(0)?,
        device_id: row.get(1)?,
        p256dh: row.get(2)?,
        auth: row.get(3)?,
        user_agent: row.get(4)?,
        created_at: row.get(5)?,
        last_push_at: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(endpoint: &str, device_id: Option<&str>) -> PushSubscriptionRecord {
        PushSubscriptionRecord {
            endpoint: endpoint.to_string(),
            device_id: device_id.map(str::to_string),
            p256dh: "c2FtcGxlLXAyNTZkaC1rZXk".to_string(),
            auth: "c2FtcGxlLWF1dGgtc2VjcmV0".to_string(),
            user_agent: Some("Mozilla/5.0 (iPhone)".to_string()),
            created_at: chrono::Utc::now(),
            last_push_at: None,
        }
    }

    #[test]
    fn subscription_round_trips_and_upserts_by_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMemoryStore::new(dir.path().join("push.db")).unwrap();
        store.initialize().unwrap();
        store
            .upsert_push_subscription(&sample("https://push.example/one", Some("dev-1")))
            .unwrap();

        let listed = store.list_push_subscriptions().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].device_id.as_deref(), Some("dev-1"));
        assert_eq!(
            listed[0].user_agent.as_deref(),
            Some("Mozilla/5.0 (iPhone)")
        );
        assert!(listed[0].last_push_at.is_none());

        // A browser re-subscribing to the same push service replaces its row
        // (same endpoint, refreshed keys) rather than duplicating it.
        let mut replaced = sample("https://push.example/one", Some("dev-1"));
        replaced.p256dh = "cmVwbGFjZWQta2V5".to_string();
        store.upsert_push_subscription(&replaced).unwrap();
        let listed = store.list_push_subscriptions().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].p256dh, "cmVwbGFjZWQta2V5");

        // A master-token client (the desktop shell) stores a NULL device.
        store
            .upsert_push_subscription(&sample("https://push.example/two", None))
            .unwrap();
        let listed = store.list_push_subscriptions().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .any(|row| row.endpoint.ends_with("/two") && row.device_id.is_none()));
    }

    #[test]
    fn deletes_target_one_endpoint_or_one_device() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMemoryStore::new(dir.path().join("push.db")).unwrap();
        store.initialize().unwrap();
        store
            .upsert_push_subscription(&sample("https://push.example/a", Some("dev-1")))
            .unwrap();
        store
            .upsert_push_subscription(&sample("https://push.example/b", Some("dev-1")))
            .unwrap();
        store
            .upsert_push_subscription(&sample("https://push.example/c", Some("dev-2")))
            .unwrap();
        store
            .upsert_push_subscription(&sample("https://push.example/d", None))
            .unwrap();

        let deleted = store
            .delete_push_subscription("https://push.example/a")
            .unwrap();
        assert!(deleted, "an existing endpoint deletes once");
        assert!(
            !store
                .delete_push_subscription("https://push.example/a")
                .unwrap(),
            "a second delete of the same endpoint is a no-op"
        );

        // Kicking dev-1 takes its one remaining subscription ("a" went with
        // the endpoint delete above); dev-2 and the master client survive.
        assert_eq!(
            store.delete_push_subscriptions_for_device("dev-1").unwrap(),
            1
        );
        let listed = store.list_push_subscriptions().unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|row| row.endpoint.as_str())
                .collect::<Vec<_>>(),
            vec!["https://push.example/c", "https://push.example/d"]
        );

        // A successful push is timestamped.
        let now = chrono::Utc::now();
        store
            .touch_push_subscription("https://push.example/c", &now)
            .unwrap();
        let listed = store.list_push_subscriptions().unwrap();
        let pushed = listed
            .iter()
            .find(|row| row.endpoint == "https://push.example/c")
            .unwrap();
        assert!(pushed.last_push_at.is_some());
    }
}
