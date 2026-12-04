//! Paired-device persistence (schema v73): one row per credential the
//! operator minted through the pairing claim. Tokens are stored only as
//! SHA-256 hex; revocation is soft so a kicked device stays auditable.

use super::*;

impl SqliteMemoryStore {
    pub fn record_device(&self, device: &DeviceRecord) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("record_device", &[]),
            params![
                &device.device_id,
                &device.name,
                &device.token_hash,
                timestamp_string(&device.created_at),
                device.last_seen_at.as_ref().map(timestamp_string),
                &device.last_ip,
                device.revoked_at.as_ref().map(timestamp_string),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_devices", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], row_from_device).map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    /// The non-revoked device a token hash belongs to, if any.
    pub fn find_device_by_token_hash(&self, token_hash: &str) -> Result<Option<DeviceRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("find_device_by_token_hash", &[]))
            .map_err(sqlite_err)?;
        stmt.query_row(params![token_hash], row_from_device)
            .optional()
            .map_err(sqlite_err)
    }

    /// Soft-revoke one device. Returns whether a live row was revoked —
    /// `false` means unknown id or already revoked, which the kick surface
    /// surfaces as a 404 rather than a silent success.
    pub fn revoke_device(
        &self,
        device_id: &str,
        revoked_at: &chrono::DateTime<chrono::Utc>,
    ) -> Result<bool> {
        let conn = self.conn()?;
        let updated = conn
            .execute(
                &sql("revoke_device", &[]),
                params![device_id, timestamp_string(revoked_at)],
            )
            .map_err(sqlite_err)?;
        Ok(updated > 0)
    }

    /// Drop every revoked device row. The durable list is the operator's UI:
    /// once kicks are acknowledged (the list's Clear control), the rows' only
    /// purpose is display history, and an unbounded revoked tail grows the
    /// operator's device list forever. Live credentials are never touched.
    pub fn purge_revoked_devices(&self) -> Result<usize> {
        let conn = self.conn()?;
        let purged = conn
            .execute(&sql("purge_revoked_devices", &[]), params![])
            .map_err(sqlite_err)?;
        Ok(purged)
    }

    pub fn touch_device(
        &self,
        device_id: &str,
        seen_at: &chrono::DateTime<chrono::Utc>,
        last_ip: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("touch_device", &[]),
            params![device_id, timestamp_string(seen_at), last_ip],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }
}

fn row_from_device(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        device_id: row.get(0)?,
        name: row.get(1)?,
        token_hash: row.get(2)?,
        created_at: row.get(3)?,
        last_seen_at: row.get(4)?,
        last_ip: row.get(5)?,
        revoked_at: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(device_id: &str, token_hash: &str) -> DeviceRecord {
        DeviceRecord {
            device_id: device_id.to_string(),
            name: "Phone".to_string(),
            token_hash: token_hash.to_string(),
            created_at: chrono::Utc::now(),
            last_seen_at: None,
            last_ip: None,
            revoked_at: None,
        }
    }

    #[test]
    fn device_round_trips_by_token_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMemoryStore::new(dir.path().join("devices.db")).unwrap();
        store.initialize().unwrap();
        store.record_device(&sample("dev-1", "hash-1")).unwrap();

        let found = store.find_device_by_token_hash("hash-1").unwrap();
        assert_eq!(found.as_ref().map(|d| d.device_id.as_str()), Some("dev-1"));
        assert!(
            store
                .find_device_by_token_hash("hash-other")
                .unwrap()
                .is_none(),
            "unknown hash finds nothing"
        );
    }

    #[test]
    fn revoked_devices_stop_matching_their_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMemoryStore::new(dir.path().join("devices.db")).unwrap();
        store.initialize().unwrap();
        store.record_device(&sample("dev-1", "hash-1")).unwrap();

        let revoked = store.revoke_device("dev-1", &chrono::Utc::now()).unwrap();
        assert!(revoked, "live row revokes once");
        assert!(
            store.find_device_by_token_hash("hash-1").unwrap().is_none(),
            "a revoked device never matches its hash"
        );
        assert!(
            !store.revoke_device("dev-1", &chrono::Utc::now()).unwrap(),
            "double revoke is a no-op"
        );
    }

    #[test]
    fn purge_revoked_drops_only_kicked_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMemoryStore::new(dir.path().join("devices.db")).unwrap();
        store.initialize().unwrap();
        store.record_device(&sample("dev-1", "hash-1")).unwrap();
        store.record_device(&sample("dev-2", "hash-2")).unwrap();
        store.revoke_device("dev-2", &chrono::Utc::now()).unwrap();

        let purged = store.purge_revoked_devices().unwrap();
        assert_eq!(purged, 1, "only the revoked row goes");
        let remaining = store.list_devices().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].device_id, "dev-1");
        assert!(
            store.find_device_by_token_hash("hash-2").unwrap().is_none(),
            "the purged row's hash matches nothing"
        );
        assert_eq!(
            store.purge_revoked_devices().unwrap(),
            0,
            "a second purge has nothing to drop"
        );
    }
}
