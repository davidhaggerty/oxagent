//! Config-file hot reload.
//!
//! The gateway's `config.toml` is a live settings surface: the gateway watches
//! its own file and applies an edit through the same transaction every settings
//! PATCH uses (`ConfigEdit::ApplyPersisted` → `runtime.reload`), so there is one
//! meaning of "reload" rather than two. The file is NOT rewritten on this path:
//! comments, ordering, and formatting the operator wrote survive, which is the
//! whole point of editing the file.
//!
//! Failure is never fatal. An unparsable or invalid edit is logged and ignored
//! — the running generation keeps serving — so a half-saved or mistyped config
//! cannot take the gateway down. The next valid write applies.
//!
//! One dedupe rule: the runtime records the file bytes each applied generation
//! came from, and a change whose bytes already match is the write this gateway
//! itself just made (a settings PATCH persists canonical TOML, then the watcher
//! sees it). Equal bytes apply once.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use tracing::{debug, info, warn};

use runtime::OxAgentRuntime;

/// Editors and the tools write in several steps (temp file, rename, chmod).
/// Coalescing them into one reload keeps a save from being applied mid-write.
const DEBOUNCE: Duration = Duration::from_millis(250);

/// Watch `config_path` for edits and apply them to the live generation.
///
/// The returned task owns the platform watcher; it ends when the channel
/// closes (the process going away) and is safe to drop on shutdown.
pub fn spawn_config_watch(
    runtime: OxAgentRuntime,
    config_path: PathBuf,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(parent) = config_path.parent().map(Path::to_path_buf) else {
            warn!(
                path = %config_path.display(),
                "Config file has no parent directory; config hot reload is off"
            );
            return;
        };
        let Some(file_name) = config_path.file_name().map(|name| name.to_owned()) else {
            warn!(
                path = %config_path.display(),
                "Config file has no file name; config hot reload is off"
            );
            return;
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        // Watch the DIRECTORY, not the file: the write tools replace the file
        // through a temp file plus rename, which gives the path a new inode and
        // silently detaches a file-level watch.
        let mut watcher = match notify::recommended_watcher(
            move |result: notify::Result<notify::Event>| {
                let Ok(event) = result else { return };
                if !(event.kind.is_modify() || event.kind.is_create() || event.kind.is_remove()) {
                    return;
                }
                if event.paths.iter().any(|path| path.ends_with(&file_name)) {
                    let _ = tx.send(());
                }
            },
        ) {
            Ok(watcher) => watcher,
            Err(error) => {
                warn!(error = %error, "Could not create the config file watcher; hot reload is off");
                return;
            }
        };
        if let Err(error) = watcher.watch(&parent, RecursiveMode::NonRecursive) {
            warn!(
                error = %error,
                dir = %parent.display(),
                "Could not watch the config directory; hot reload is off"
            );
            return;
        }
        info!(path = %config_path.display(), "Watching the config file for edits");

        while rx.recv().await.is_some() {
            // Coalesce the several writes one save emits (temp file, rename,
            // chmod), then apply exactly once. The drain does not re-sleep: a
            // loop that kept extending the window would never settle under a
            // writer that keeps writing.
            tokio::time::sleep(DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            apply_config_file(&runtime, &config_path).await;
        }
        drop(watcher);
    })
}

/// Re-read the file and, when it differs from the applied bytes, hand it to
/// the runtime. Invalid edits are logged and ignored.
async fn apply_config_file(runtime: &OxAgentRuntime, config_path: &Path) {
    let bytes = match std::fs::read(config_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            // A delete from a rename or an editor swap is routine; it is the
            // running config that keeps serving either way.
            debug!(
                path = %config_path.display(),
                error = %error,
                "Config file vanished mid-edit; keeping the running config"
            );
            return;
        }
    };
    if runtime.config_file_applied_bytes().as_deref() == Some(bytes.as_slice()) {
        return;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        warn!(
            path = %config_path.display(),
            "Ignoring config edit that is not valid UTF-8; the running config is unchanged"
        );
        return;
    };
    match apply_persisted_text(runtime, config_path, text).await {
        Ok(generation) => info!(
            path = %config_path.display(),
            generation,
            "Configuration reloaded from the file"
        ),
        Err(error) => warn!(
            path = %config_path.display(),
            error = %error,
            "Ignoring config edit the gateway cannot apply; the running config is unchanged"
        ),
    }
}

/// Validate `text` as the config at `path` and make it live without touching
/// the file — the caller has already written those exact bytes.
///
/// Returns the new generation id. The failure is the parse/validate error in
/// the operator's own dialect (`Failed to parse config …: line 12, column 3`).
pub(crate) async fn apply_persisted_text(
    runtime: &OxAgentRuntime,
    path: &Path,
    text: &str,
) -> shared::error::Result<u64> {
    let config = config::Config::parse_text(text, path)?;
    let receipt = runtime
        .reload(runtime::ConfigEdit::ApplyPersisted {
            config,
            bytes: text.as_bytes().to_vec(),
        })
        .await?;
    Ok(receipt.generation_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn test_runtime(dir: &Path) -> (OxAgentRuntime, PathBuf) {
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace;
        config.agent.model = "test-model".to_string();
        config.agent.memory_path = dir.join("memory.db");
        if let Some(agent) = config.multi_agent.agents.get_mut("local") {
            agent.provider.model = "test-model".to_string();
        }
        let memory = runtime::memory::Store::open_sqlite(&dir.join("memory.db"))
            .await
            .unwrap();
        let config_path = dir.join("config.toml");
        config.save_to_path(&config_path).unwrap();
        let runtime = runtime::RuntimeBuilder::from_config_and_store(config, memory)
            .with_config_path(config_path.clone())
            .build()
            .await
            .unwrap();
        (runtime, config_path)
    }

    /// Write the file until the change is applied, then stop — the write that
    /// proves the watcher is receiving has no fixed latency (the platform
    /// watcher arms asynchronously, and a loaded machine can miss the first
    /// event), so the test drives it instead of sleeping and hoping.
    async fn write_until_applied(
        runtime: &OxAgentRuntime,
        config_path: &Path,
        concurrency: usize,
        contents: String,
    ) -> bool {
        for _ in 0..120 {
            std::fs::write(config_path, &contents).unwrap();
            for _ in 0..4 {
                if runtime
                    .generation()
                    .config
                    .gateway
                    .runtime
                    .benchmark_max_concurrency
                    == concurrency
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        false
    }

    /// Writing the file applies its content to the live generation.
    #[tokio::test]
    async fn an_edit_to_the_file_reaches_the_live_generation() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, config_path) = test_runtime(dir.path()).await;
        let watch = spawn_config_watch(runtime.clone(), config_path.clone());

        let mut edited = (*runtime.generation().config).clone();
        edited.gateway.runtime.benchmark_max_concurrency = 3;
        let applied = write_until_applied(
            &runtime,
            &config_path,
            3,
            toml::to_string_pretty(&edited).unwrap(),
        )
        .await;
        watch.abort();
        assert!(
            applied,
            "the watched edit never reached the live generation"
        );
    }

    /// A broken edit leaves the running config serving.
    #[tokio::test]
    async fn an_unparsable_edit_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, config_path) = test_runtime(dir.path()).await;
        let generation_before = runtime.generation().id;
        std::fs::write(&config_path, "this is not = valid toml\n").unwrap();
        apply_config_file(&runtime, &config_path).await;

        assert_eq!(runtime.generation().id, generation_before);
    }

    /// A settings PATCH persists the file itself; the watcher must not apply
    /// that write a second time.
    #[tokio::test]
    async fn the_runtimes_own_write_is_not_applied_twice() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, config_path) = test_runtime(dir.path()).await;

        let mut next = (*runtime.generation().config).clone();
        next.gateway.runtime.benchmark_max_concurrency = 2;
        let receipt = runtime
            .reload(runtime::ConfigEdit::Replace(next))
            .await
            .unwrap();
        apply_config_file(&runtime, &config_path).await;

        assert_eq!(
            runtime.generation().id,
            receipt.generation_id,
            "the watcher re-applied the reload's own write"
        );
    }

    /// The reload path never rewrites the file, so operator comments survive.
    #[tokio::test]
    async fn applying_a_persisted_edit_keeps_the_files_own_text() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, config_path) = test_runtime(dir.path()).await;

        let mut edited = (*runtime.generation().config).clone();
        edited.gateway.runtime.benchmark_max_concurrency = 5;
        let text = format!(
            "# the operator's own comment\n{}",
            toml::to_string_pretty(&edited).unwrap()
        );
        std::fs::write(&config_path, &text).unwrap();

        apply_persisted_text(&runtime, &config_path, &text)
            .await
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(&config_path).unwrap(),
            text,
            "a post-edit reload must not reformat the operator's file"
        );
        assert_eq!(
            runtime
                .generation()
                .config
                .gateway
                .runtime
                .benchmark_max_concurrency,
            5
        );
    }
}
