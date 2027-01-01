//! Canvas panel service — the typed boundary behind the gateway's
//! `/api/v1/sessions/:id/canvas*` routes (snapshot, operator push, close,
//! artifact bytes) and the session-delete cleanup hook. The agent's `canvas`
//! tool (in the agent crate, which cannot depend on runtime) writes through
//! the same Store methods and the same `shared::canvas` helpers — URL policy,
//! artifact layout, kind classification, and content-path format are
//! single-sourced in `shared`, so the agent path and the operator path can
//! never drift apart.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use arc_swap::ArcSwap;
use config::Config;
use memory::Store;
use shared::canvas::{
    artifact_file_name, canvas_artifact_dir, canvas_content_path, default_browser_title,
    kind_for_extension, resolve_canvas_artifact, validate_canvas_url, CanvasTab, CanvasTabInput,
    CANVAS_KIND_BROWSER, CANVAS_KIND_PDF, CANVAS_MAX_ARTIFACT_BYTES, CANVAS_SOURCE_OPERATOR,
};
use shared::error::Error;

use crate::OxAgentRuntime;

/// MIME type reported for artifact bytes, keyed by the tab's kind and the
/// content-path extension (the desktop maps it onto blob URLs).
pub fn canvas_mime_for_path(content_path: &str, kind: &str) -> &'static str {
    let ext = Path::new(content_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match (kind, ext.as_str()) {
        ("html", _) => "text/html",
        (CANVAS_KIND_PDF, _) => "application/pdf",
        (_, "png") => "image/png",
        (_, "jpg" | "jpeg") => "image/jpeg",
        (_, "gif") => "image/gif",
        (_, "webp") => "image/webp",
        (_, "svg") => "image/svg+xml",
        (_, "avif") => "image/avif",
        (_, "bmp") => "image/bmp",
        (_, "md" | "markdown" | "mdx") => "text/markdown",
        _ => "application/octet-stream",
    }
}

/// The Canvas panel service. Config rides an [`ArcSwap`] like
/// [`crate::services::BenchmarkService`], so a gateway-settings reload takes
/// effect on the next push (retention cap, allowed hosts).
#[derive(Clone)]
pub struct CanvasService {
    store: Arc<Store>,
    config: Arc<ArcSwap<Config>>,
}

impl CanvasService {
    pub(crate) fn new(store: Arc<Store>, config: Arc<Config>) -> Self {
        Self {
            store,
            config: Arc::new(ArcSwap::from(config)),
        }
    }

    pub(crate) fn replace_config(&self, config: Arc<Config>) {
        self.config.store(config);
    }

    pub fn from_store(store: Arc<Store>, config: Arc<Config>) -> Self {
        Self::new(store, config)
    }

    fn config_snapshot(&self) -> Arc<Config> {
        Arc::clone(&self.config.load())
    }

    /// Every tab for a session, oldest-first — the strip order.
    pub async fn snapshot(&self, session_id: &str) -> Result<Vec<CanvasTab>> {
        Ok(self.store.list_canvas_tabs(&session_id.to_string()).await?)
    }

    /// One tab, scoped to its session.
    pub async fn get(&self, session_id: &str, tab_id: &str) -> Result<Option<CanvasTab>> {
        Ok(self
            .store
            .get_canvas_tab(&session_id.to_string(), tab_id)
            .await?)
    }

    /// Operator push: open a browser tab. Same URL policy as the agent path
    /// (`shared::canvas::validate_canvas_url`) — neither surface can launder
    /// the other.
    pub async fn push_url(
        &self,
        session_id: &str,
        url: &str,
        title: Option<String>,
    ) -> Result<CanvasTab> {
        let normalized = validate_canvas_url(url, &self.config_snapshot().canvas.allowed_hosts)
            .map_err(|error| Error::Config(error.to_string()))?;
        let parsed = url::Url::parse(&normalized)
            .map_err(|error| Error::Config(format!("canvas URL re-parse failed: {error}")))?;
        let default_title = default_browser_title(&parsed);
        // One tab per URL: pushing a URL that already has an open browser tab
        // focuses that tab instead of forking a duplicate row.
        let existing = self
            .store
            .list_canvas_tabs(&session_id.to_string())
            .await?
            .into_iter()
            .find(|tab| {
                tab.kind == CANVAS_KIND_BROWSER && tab.url.as_deref() == Some(normalized.as_str())
            });
        if let Some(existing) = existing {
            let title = title
                .map(|title| title.trim().to_string())
                .filter(|title| !title.is_empty() && title != &existing.title);
            let Some(title) = title else {
                return Ok(existing);
            };
            return self
                .store
                .update_canvas_tab(
                    &session_id.to_string(),
                    &existing.id,
                    CanvasTabInput {
                        kind: CANVAS_KIND_BROWSER.to_string(),
                        title,
                        url: existing.url.clone(),
                        content_path: existing.content_path.clone(),
                        source: existing.source.clone(),
                    },
                )
                .await?
                .ok_or_else(|| anyhow::anyhow!("canvas tab vanished during reuse"));
        }
        let tab = self
            .store
            .create_canvas_tab(
                &session_id.to_string(),
                CanvasTabInput {
                    kind: CANVAS_KIND_BROWSER.to_string(),
                    title: title.unwrap_or(default_title),
                    url: Some(normalized),
                    content_path: None,
                    source: CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await?;
        self.enforce_retention(session_id, None).await?;
        Ok(tab)
    }

    /// Operator navigation: point an existing browser tab at a new URL (the
    /// desktop's URL bar). Same URL policy as `push_url` — the operator path
    /// can't reach hosts the agent couldn't — and the tab must already be a
    /// browser tab in this session (no cross-session or artifact-tab reuse).
    pub async fn navigate_url(
        &self,
        session_id: &str,
        tab_id: &str,
        url: &str,
    ) -> Result<CanvasTab> {
        let normalized = validate_canvas_url(url, &self.config_snapshot().canvas.allowed_hosts)
            .map_err(|error| Error::Config(error.to_string()))?;
        let existing = self
            .store
            .get_canvas_tab(&session_id.to_string(), tab_id)
            .await?
            .ok_or_else(|| Error::Config(format!("canvas tab '{tab_id}' does not exist")))?;
        if existing.kind != CANVAS_KIND_BROWSER {
            return Err(Error::Config("only browser tabs can navigate".into()).into());
        }
        self.store
            .update_canvas_tab(
                &session_id.to_string(),
                tab_id,
                CanvasTabInput {
                    kind: existing.kind.clone(),
                    title: existing.title.clone(),
                    url: Some(normalized),
                    content_path: existing.content_path.clone(),
                    source: existing.source.clone(),
                },
            )
            .await?
            .ok_or_else(|| anyhow::anyhow!("canvas tab vanished during navigate"))
    }

    /// Operator push: open a workspace file. Path safety mirrors the
    /// read/glob dialect; the artifact is copied into the canvas dir so the
    /// tab outlives edits to the source file.
    pub async fn push_file(
        &self,
        session_id: &str,
        workspace: &Path,
        raw_path: &str,
        title: Option<String>,
    ) -> Result<CanvasTab> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(Error::Config("canvas push needs a `path`".into()).into());
        }
        let resolved = resolve_within(workspace, trimmed)?;
        let meta = tokio::fs::metadata(&resolved)
            .await
            .map_err(|error| Error::Config(format!("failed to stat '{trimmed}': {error}")))?;
        if !meta.is_file() {
            return Err(Error::Config(format!("'{trimmed}' is not a regular file")).into());
        }
        if meta.len() as usize > CANVAS_MAX_ARTIFACT_BYTES {
            return Err(Error::Config(format!(
                "'{trimmed}' is {} bytes; canvas artifacts are capped at {CANVAS_MAX_ARTIFACT_BYTES}",
                meta.len()
            ))
            .into());
        }
        let kind = kind_for_extension(&resolved).to_string();
        let tab = self
            .store
            .create_canvas_tab(
                &session_id.to_string(),
                CanvasTabInput {
                    kind: kind.clone(),
                    title: title.unwrap_or_else(|| {
                        resolved
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| trimmed.to_string())
                    }),
                    url: None,
                    content_path: None,
                    source: CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await?;
        let bytes = tokio::fs::read(&resolved)
            .await
            .map_err(|error| Error::Config(format!("failed to read '{trimmed}': {error}")))?;
        let file_name = artifact_file_name(&tab.id, &resolved);
        if let Err(error) = write_artifact(
            &canvas_artifact_dir(workspace, session_id),
            &file_name,
            &bytes,
        ) {
            let _ = self
                .store
                .delete_canvas_tab(&session_id.to_string(), &tab.id)
                .await;
            return Err(Error::Config(format!("failed to store canvas artifact: {error}")).into());
        }
        let tab = self
            .store
            .update_canvas_tab(
                &session_id.to_string(),
                &tab.id,
                CanvasTabInput {
                    kind,
                    title: tab.title.clone(),
                    url: None,
                    content_path: Some(canvas_content_path(session_id, &file_name)),
                    source: CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await?
            .ok_or_else(|| anyhow::anyhow!("canvas tab vanished during push"))?;
        self.enforce_retention(session_id, Some(workspace)).await?;
        Ok(tab)
    }

    /// Operator push: open bytes the gateway itself produced (a rendered
    /// benchmark artifact) as a canvas tab. Same lifecycle as [`Self::push_file`]
    /// — row first, bytes into the canvas dir, row pointed at them, retention —
    /// so a tab created this way is indistinguishable from any other artifact
    /// tab and every panel affordance (reload, ticket document, screenshot,
    /// open-in-browser) works unchanged.
    // The caller supplies the display shape (kind, extension, title), the
    // bytes, and the scope; a struct would move the same seven fields to a call
    // site that builds them once.
    #[allow(clippy::too_many_arguments)]
    pub async fn push_document(
        &self,
        session_id: &str,
        workspace: &Path,
        kind: &str,
        file_extension: &str,
        title: String,
        bytes: &[u8],
        // Where the document lives inside its ticket's scope, encoded for the
        // surface that re-mints the ticket (a benchmark cell's page must keep
        // resolving `./vendor/…` after a panel reload). Stored on the tab row
        // because the live ticket is minted per snapshot: a scope that is not
        // recorded here is gone the moment anything re-reads the panel.
        scope: Option<&str>,
    ) -> Result<CanvasTab> {
        if bytes.len() > CANVAS_MAX_ARTIFACT_BYTES {
            return Err(Error::Config(format!(
                "canvas artifact is {} bytes; canvas artifacts are capped at {CANVAS_MAX_ARTIFACT_BYTES}",
                bytes.len()
            ))
            .into());
        }
        let tab = self
            .store
            .create_canvas_tab(
                &session_id.to_string(),
                CanvasTabInput {
                    kind: kind.to_string(),
                    title,
                    url: None,
                    content_path: None,
                    source: CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await?;
        let file_name = format!(
            "{}.{}",
            tab.id,
            file_extension.trim().trim_start_matches('.')
        );
        if let Err(error) = write_artifact(
            &canvas_artifact_dir(workspace, session_id),
            &file_name,
            bytes,
        ) {
            let _ = self
                .store
                .delete_canvas_tab(&session_id.to_string(), &tab.id)
                .await;
            return Err(Error::Config(format!("failed to store canvas artifact: {error}")).into());
        }
        let tab = self
            .store
            .update_canvas_tab(
                &session_id.to_string(),
                &tab.id,
                CanvasTabInput {
                    kind: kind.to_string(),
                    title: tab.title.clone(),
                    url: scope.map(str::to_string),
                    content_path: Some(canvas_content_path(session_id, &file_name)),
                    source: CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await?
            .ok_or_else(|| anyhow::anyhow!("canvas tab vanished during push"))?;
        self.enforce_retention(session_id, Some(workspace)).await?;
        Ok(tab)
    }

    pub async fn close_tab(
        &self,
        session_id: &str,
        workspace: &Path,
        tab_id: &str,
    ) -> Result<bool> {
        let removed = self
            .store
            .get_canvas_tab(&session_id.to_string(), tab_id)
            .await?;
        if !self
            .store
            .delete_canvas_tab(&session_id.to_string(), tab_id)
            .await?
        {
            return Ok(false);
        }
        if let Some(tab) = removed {
            if let Some(content_path) = &tab.content_path {
                remove_artifact(workspace, content_path);
            }
        }
        Ok(true)
    }

    /// Clear every tab for a session (unlinks their artifacts). Returns the
    /// number of tabs removed.
    pub async fn clear_tabs(&self, session_id: &str, workspace: &Path) -> Result<usize> {
        let removed = self
            .store
            .clear_canvas_tabs(&session_id.to_string())
            .await?;
        for tab in &removed {
            if let Some(content_path) = &tab.content_path {
                remove_artifact(workspace, content_path);
            }
        }
        Ok(removed.len())
    }

    /// An artifact tab's raw bytes (row + MIME + bytes) for the raw route.
    /// `Ok(None)` when the tab is unknown; browser tabs carry no artifact, so
    /// they read as a client-shaped error.
    pub async fn artifact_bytes(
        &self,
        session_id: &str,
        workspace: &Path,
        tab_id: &str,
    ) -> Result<Option<(CanvasTab, &'static str, Vec<u8>)>> {
        let Some(tab) = self
            .store
            .get_canvas_tab(&session_id.to_string(), tab_id)
            .await?
        else {
            return Ok(None);
        };
        if tab.kind == CANVAS_KIND_BROWSER {
            return Err(Error::Config("browser tabs have no artifact bytes".into()).into());
        }
        let Some(content_path) = tab.content_path.clone() else {
            return Err(Error::Config("tab has no artifact bytes".into()).into());
        };
        let absolute = resolve_canvas_artifact(workspace, &content_path).ok_or_else(|| {
            Error::Config("tab artifact is missing or resolves outside the workspace".into())
        })?;
        let bytes = tokio::fs::read(&absolute)
            .await
            .map_err(|error| Error::Config(format!("failed to read canvas artifact: {error}")))?;
        let mime = canvas_mime_for_path(&content_path, &tab.kind);
        Ok(Some((tab, mime, bytes)))
    }

    /// `[canvas] tab_retention` on the operator path: evict the oldest tabs
    /// beyond the cap and unlink their artifacts. Best-effort — a prune
    /// failure never fails the push.
    async fn enforce_retention(&self, session_id: &str, workspace: Option<&Path>) -> Result<()> {
        let keep = self.config_snapshot().canvas.tab_retention;
        if keep == 0 {
            return Ok(());
        }
        let pruned = self
            .store
            .prune_canvas_tabs(&session_id.to_string(), keep)
            .await?;
        if let Some(workspace) = workspace {
            for tab in &pruned {
                if let Some(content_path) = &tab.content_path {
                    remove_artifact(workspace, content_path);
                }
            }
        }
        Ok(())
    }
}

/// Resolve a workspace-relative (or absolute) input path with the uniform
/// write-surface dialect — traversal- and symlink-safe, mirroring the tools
/// crate's contained `sandbox_write_path` semantics. Canvas artifacts stay
/// workspace-scoped even though the file tools' reads are free.
fn resolve_within(workspace: &Path, raw: &str) -> Result<PathBuf> {
    let input = Path::new(raw);
    let full_path = if input.is_absolute() {
        input.to_path_buf()
    } else {
        workspace.join(input)
    };
    if full_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(Error::Config(format!("Path '{raw}' resolves outside workspace")).into());
    }
    let canon_workspace = workspace
        .canonicalize()
        .map_err(|error| Error::Config(format!("Cannot resolve workspace: {error}")))?;
    match full_path.canonicalize() {
        Ok(canon_path) => {
            if canon_path.starts_with(&canon_workspace) {
                Ok(canon_path)
            } else {
                Err(Error::Config(format!("Path '{raw}' resolves outside workspace")).into())
            }
        }
        Err(_) => Err(Error::Config(format!("Path '{raw}' does not exist in workspace")).into()),
    }
}

fn write_artifact(dir: &Path, file_name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(file_name), bytes)
}

/// Best-effort unlink; missing files are the quiet case.
fn remove_artifact(workspace: &Path, content_path: &str) {
    if let Some(absolute) = resolve_canvas_artifact(workspace, content_path) {
        if let Err(error) = std::fs::remove_file(&absolute) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    ?error,
                    path = %absolute.display(),
                    "failed to remove canvas artifact file"
                );
            }
        }
    }
}

/// Remove `<workspace>/.oxagent/canvas/<session>/` for a session about to be
/// deleted — the spool-cleanup hook's sibling. Both session-delete surfaces
/// (the gateway's `DELETE /api/v1/sessions/:id` and the CLI's
/// `sessions delete`) call it before the row goes away, because the session's
/// project-root metadata dies with the row. Best-effort by design.
pub async fn remove_session_canvas(runtime: &OxAgentRuntime, session_id: &str) {
    let meta = runtime.sessions().metadata(&session_id.to_string()).await;
    let Some(root) = crate::agent::selected_project_root(meta.as_ref()) else {
        return;
    };
    let dir: PathBuf = PathBuf::from(root)
        .join(shared::canvas::CANVAS_DIR_NAME)
        .join(session_id);
    if let Err(error) = std::fs::remove_dir_all(&dir) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                ?error,
                dir = %dir.display(),
                "failed to remove the deleted session's canvas artifact dir"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn service() -> (tempfile::TempDir, CanvasService, OxAgentRuntime) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = dir.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let store = Arc::new(Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let runtime = crate::RuntimeBuilder::from_config_and_store(
            config.clone(),
            std::sync::Arc::clone(&store),
        )
        .build()
        .await
        .unwrap();
        // The canvas_tabs FK requires the session row to exist.
        runtime
            .sessions()
            .create_with_metadata("s1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        (dir, CanvasService::new(store, Arc::new(config)), runtime)
    }

    #[tokio::test]
    async fn push_url_enforces_the_shared_policy_and_snapshots() {
        let (_dir, service, _runtime) = service().await;
        service
            .push_url("s1", "http://localhost:5173", Some("Vite".into()))
            .await
            .unwrap();
        let tabs = service.snapshot("s1").await.unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].source, CANVAS_SOURCE_OPERATOR);
        assert!(service
            .push_url("s1", "http://example.com", None)
            .await
            .is_err());
        assert!(service
            .push_url("s1", "file:///etc/passwd", None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn push_url_reuses_a_tab_at_the_same_url_and_titles_by_path() {
        let (_dir, service, _runtime) = service().await;
        let first = service
            .push_url("s1", "http://127.0.0.1:4173/oxagent", None)
            .await
            .unwrap();
        assert_eq!(first.title, "127.0.0.1:4173/oxagent");
        let again = service
            .push_url("s1", "http://127.0.0.1:4173/oxagent", None)
            .await
            .unwrap();
        assert_eq!(again.id, first.id, "the same URL focuses the open tab");
        let tabs = service.snapshot("s1").await.unwrap();
        assert_eq!(tabs.len(), 1, "one tab per URL");
    }

    #[tokio::test]
    async fn navigate_url_repoints_an_existing_browser_tab() {
        let (_dir, service, _runtime) = service().await;
        let tab = service
            .push_url("s1", "http://localhost:5173", None)
            .await
            .unwrap();
        let navigated = service
            .navigate_url("s1", &tab.id, "http://127.0.0.1:8080/app")
            .await
            .unwrap();
        assert_eq!(navigated.id, tab.id);
        assert_eq!(navigated.url.as_deref(), Some("http://127.0.0.1:8080/app"));
        assert!(navigated.updated_at >= tab.created_at);
        let tabs = service.snapshot("s1").await.unwrap();
        assert_eq!(tabs.len(), 1, "navigation reuses the tab, never forks one");
        assert_eq!(tabs[0].url.as_deref(), Some("http://127.0.0.1:8080/app"));
    }

    #[tokio::test]
    async fn navigate_url_honors_the_policy_and_tab_kind() {
        let (dir, service, _runtime) = service().await;
        let workspace = dir.path();
        std::fs::write(workspace.join("doc.md"), "# Hello").unwrap();
        let artifact_tab = service
            .push_file("s1", workspace, "doc.md", None)
            .await
            .unwrap();
        let tab = service
            .push_url("s1", "http://localhost:5173", None)
            .await
            .unwrap();

        // Same URL policy as push — no allowlisted-host laundering.
        assert!(service
            .navigate_url("s1", &tab.id, "http://example.com")
            .await
            .is_err());
        // Unknown id and artifact tabs are refused.
        assert!(service
            .navigate_url("s1", "no-such-tab", "http://localhost:9")
            .await
            .is_err());
        assert!(service
            .navigate_url("s1", &artifact_tab.id, "http://localhost:9")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn push_file_copies_closes_and_serves_bytes() {
        let (dir, service, _runtime) = service().await;
        let workspace = dir.path();
        std::fs::write(workspace.join("doc.md"), "# Hello").unwrap();

        let tab = service
            .push_file("s1", workspace, "doc.md", None)
            .await
            .unwrap();
        assert_eq!(tab.kind, "markdown");
        let (fetched, mime, bytes) = service
            .artifact_bytes("s1", workspace, &tab.id)
            .await
            .unwrap()
            .expect("artifact bytes");
        assert_eq!(mime, "text/markdown");
        assert_eq!(bytes, b"# Hello");
        assert_eq!(fetched.id, tab.id);

        // Editing the source leaves the snapshot intact.
        std::fs::write(workspace.join("doc.md"), "changed").unwrap();
        let (_, _, unchanged) = service
            .artifact_bytes("s1", workspace, &tab.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(unchanged, b"# Hello");

        // Browser tabs carry no bytes.
        let browser = service
            .push_url("s1", "http://127.0.0.1:9", None)
            .await
            .unwrap();
        assert!(service
            .artifact_bytes("s1", workspace, &browser.id)
            .await
            .is_err());

        // Close unlinks the artifact.
        assert!(service.close_tab("s1", workspace, &tab.id).await.unwrap());
        assert!(service
            .artifact_bytes("s1", workspace, &tab.id)
            .await
            .unwrap()
            .is_none());
        assert!(!service.close_tab("s1", workspace, &tab.id).await.unwrap());

        // Outside paths are refused.
        assert!(service
            .push_file("s1", workspace, "../outside.md", None)
            .await
            .is_err());
        assert!(service
            .push_file("s1", workspace, "/etc/passwd", None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn clear_tabs_unlinks_every_artifact() {
        let (dir, service, _runtime) = service().await;
        let workspace = dir.path();
        std::fs::write(workspace.join("a.md"), "a").unwrap();
        std::fs::write(workspace.join("b.md"), "b").unwrap();
        service
            .push_file("s1", workspace, "a.md", None)
            .await
            .unwrap();
        service
            .push_file("s1", workspace, "b.md", None)
            .await
            .unwrap();
        let canvas_dir = canvas_artifact_dir(workspace, "s1");
        assert_eq!(std::fs::read_dir(&canvas_dir).unwrap().count(), 2);

        assert_eq!(service.clear_tabs("s1", workspace).await.unwrap(), 2);
        assert!(service.snapshot("s1").await.unwrap().is_empty());
        assert!(!canvas_dir.exists() || std::fs::read_dir(&canvas_dir).unwrap().count() == 0);
    }

    #[tokio::test]
    async fn deleting_a_session_removes_only_its_canvas_dir() {
        let (dir, _service, runtime) = service().await;
        let workspace = dir.path();
        let a = workspace.join(".oxagent/canvas/session-a");
        let b = workspace.join(".oxagent/canvas/session-b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("x.html"), "<p>x</p>").unwrap();
        std::fs::write(b.join("y.html"), "<p>y</p>").unwrap();

        runtime
            .sessions()
            .create_with_metadata(
                "session-a".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        runtime
            .sessions()
            .update_metadata(&"session-a".to_string(), |meta| {
                shared::types::apply_project_root(
                    meta,
                    Some(workspace.to_str().expect("utf-8 tempdir path")),
                );
            })
            .await
            .unwrap();

        remove_session_canvas(&runtime, "session-a").await;
        assert!(!a.exists(), "the deleted session's canvas dir must go");
        assert!(
            b.exists(),
            "a sibling session sharing the workspace keeps its dir"
        );

        // A session with no project root (or no row) is a silent no-op.
        remove_session_canvas(&runtime, "never-existed").await;
    }
}
