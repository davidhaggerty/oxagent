//! Install shipped benchmark templates into a durable profile.
//!
//! A template in [`benchmarks`] is code, not a row: the Bench tab lists what
//! `benchmarks` table holds. Before this installer the only surface that
//! turned a template into a definition was the zero-definition welcome card,
//! so an existing profile never received suites added by an update. The
//! gateway calls [`install_shipped_benchmarks`] at startup; each profile
//! installs a template once and keeps a marker afterward. An operator who
//! deletes a shipped definition is not overruled by the next restart, and a
//! newly shipped id is still installed.

use shared::error::Result;

/// What one startup installation pass did. Only newly created ids are
/// reported; an existing definition is never edited or version-bumped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShippedBenchmarkInstallReport {
    pub installed: Vec<String>,
}

/// Ensure every built-in template this binary ships exists in `store`.
///
/// The marker is written for an already-present definition too, so a profile
/// upgrading from a build with no installer adopts its existing rows without
/// touching them and does not recreate a later deliberate deletion.
pub async fn install_shipped_benchmarks(
    store: &std::sync::Arc<memory::Store>,
) -> Result<ShippedBenchmarkInstallReport> {
    let mut report = ShippedBenchmarkInstallReport::default();
    for template_id in shared::api::BENCHMARK_TEMPLATE_IDS {
        if store.benchmark_template_installed(template_id).await? {
            continue;
        }
        if store.get_benchmark(template_id).await?.is_none() {
            let definition = benchmarks::benchmark_from_template(template_id).ok_or_else(|| {
                shared::error::Error::Config(format!(
                    "benchmark template '{template_id}' is advertised but has no builder"
                ))
            })?;
            store.upsert_benchmark(definition).await?;
            report.installed.push((*template_id).to_string());
        }
        store.mark_benchmark_template_installed(template_id).await?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    async fn store_in(dir: &tempfile::TempDir) -> Arc<memory::Store> {
        let memory = memory::Memory::load_persistent(dir.path().join("memory.db"))
            .await
            .unwrap();
        Arc::new(memory::Store::from(memory))
    }

    async fn ids(store: &memory::Store) -> Vec<String> {
        let mut ids: Vec<String> = store
            .list_benchmarks()
            .await
            .unwrap()
            .into_iter()
            .map(|definition| definition.benchmark_id)
            .collect();
        ids.sort();
        ids
    }

    #[tokio::test]
    async fn installs_every_shipped_template_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir).await;

        let report = install_shipped_benchmarks(&store).await.unwrap();
        let expected: Vec<String> = shared::api::BENCHMARK_TEMPLATE_IDS
            .iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(report.installed, expected);
        let mut sorted = expected.clone();
        sorted.sort();
        assert_eq!(ids(&store).await, sorted);
        for id in &expected {
            assert!(store.benchmark_template_installed(id).await.unwrap());
            let definition = store.get_benchmark(id).await.unwrap().unwrap();
            assert!(!definition.tasks.is_empty(), "{id} installed with no tasks");
            assert_eq!(
                definition.version,
                benchmarks::benchmark_from_template(id).unwrap().version
            );
        }

        let before = ids(&store).await;
        let second = install_shipped_benchmarks(&store).await.unwrap();
        assert!(second.installed.is_empty());
        assert_eq!(ids(&store).await, before);
    }

    #[tokio::test]
    async fn upgrading_a_profile_adopts_existing_definitions_without_editing_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir).await;
        let mut definition = benchmarks::benchmark_from_template("jade-pagoda-garden").unwrap();
        definition.name = "My renamed pagoda suite".to_string();
        let version = definition.version;
        store.upsert_benchmark(definition).await.unwrap();

        let report = install_shipped_benchmarks(&store).await.unwrap();
        assert!(!report.installed.contains(&"jade-pagoda-garden".to_string()));
        let stored = store
            .get_benchmark("jade-pagoda-garden")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.name, "My renamed pagoda suite");
        assert_eq!(stored.version, version);
        assert!(store
            .benchmark_template_installed("jade-pagoda-garden")
            .await
            .unwrap());
        assert!(report.installed.contains(&"abyssal-bloom".to_string()));
    }

    #[tokio::test]
    async fn a_deleted_shipped_template_stays_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir).await;
        install_shipped_benchmarks(&store).await.unwrap();
        store.delete_benchmark("clockwork-cascade").await.unwrap();
        assert!(store
            .get_benchmark("clockwork-cascade")
            .await
            .unwrap()
            .is_none());

        let report = install_shipped_benchmarks(&store).await.unwrap();
        assert!(report.installed.is_empty());
        assert!(store
            .get_benchmark("clockwork-cascade")
            .await
            .unwrap()
            .is_none());
    }
}
