//! Canvas tool.
//!
//! `canvas` lets the agent open surfaces in the desktop Canvas panel: a
//! browser pane pointed at a (loopback-by-default) dev server the agent is
//! building, a generated HTML document loaded in a sandboxed iframe on its own
//! origin, or a workspace file (markdown / image / pdf / generic) displayed
//! as an artifact. The panel is display-only for the model — `show_html`
//! bodies and `show_file` copies land under
//! `<workspace>/.oxagent/canvas/<session>/` (the tool-result spool pattern),
//! and tab rows persist in `canvas_tabs` (schema v54) so the panel survives
//! restarts and late-joining clients.
//!
//! Client-agnostic by design: a CLI run persists the same rows and the tool
//! result prints the artifact path; the desktop merely renders. Display-class
//! (`is_mutation() = false`) — plan-mode permitted; showing a file mutates
//! nothing the workspace tracks (`.oxagent/` is the harness's own space, the
//! same carve-out the spool and checkpoint state ride).

use async_trait::async_trait;
use memory::Store;
use serde_json::json;
use shared::canvas::{
    canvas_artifact_dir, default_browser_title, validate_canvas_url, CanvasTabInput,
    CanvasUpdateEvent, CANVAS_KIND_BROWSER, CANVAS_KIND_FILE, CANVAS_KIND_HTML, CANVAS_KIND_IMAGE,
    CANVAS_KIND_MARKDOWN, CANVAS_KIND_PDF, CANVAS_MAX_ARTIFACT_BYTES, CANVAS_SOURCE_AGENT,
};
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// How young a tab may be before the close guard treats closing it as
/// destroying a just-published surface (the voxelcraft failure shape).
const FRESH_TAB_CLOSE_WINDOW_SECS: i64 = 120;

/// `canvas` — one tool, five actions. Serial execution is not forced (the
/// serial lever is `is_mutation`, and a display tool must not gate on
/// approvals); ordering determinism comes from the `(created_at, id)` strip
/// order instead.
#[derive(Debug)]
pub struct CanvasTool {
    store: Arc<Store>,
    config: Arc<config::Config>,
}

impl CanvasTool {
    pub fn new(store: Arc<Store>, config: Arc<config::Config>) -> Self {
        Self { store, config }
    }

    /// `show_url` — policy-checked browser tab. With `tab_id` the named browser
    /// tab is repointed in place; without it an existing browser tab already at
    /// that URL is reused instead of forking a duplicate row.
    async fn show_url(
        &self,
        ctx: &ToolContext,
        url: Option<&str>,
        title: Option<String>,
        tab_id: Option<&str>,
    ) -> Result<ToolResult> {
        let Some(raw_url) = url.map(str::trim).filter(|value| !value.is_empty()) else {
            return Err(Error::Tool(
                "canvas show_url needs a `url` (http/https; loopback by default)".to_string(),
            ));
        };
        let allowed_hosts = self.config.canvas.allowed_hosts.clone();
        let normalized = validate_canvas_url(raw_url, &allowed_hosts)
            .map_err(|error| Error::Tool(error.to_string()))?;
        let parsed = url::Url::parse(&normalized).map_err(|error| {
            Error::Tool(format!("canvas URL re-parse failed unexpectedly: {error}"))
        })?;
        let message = format!("Browser tab open: {normalized}");

        if let Some(named) = tab_id.map(str::trim).filter(|value| !value.is_empty()) {
            return self
                .navigate_browser_tab(ctx, named, &normalized, title, &message)
                .await;
        }
        let existing = self
            .store
            .list_canvas_tabs(&ctx.session_id)
            .await?
            .into_iter()
            .find(|tab| {
                tab.kind == CANVAS_KIND_BROWSER && tab.url.as_deref() == Some(normalized.as_str())
            });
        if let Some(existing) = existing {
            let tab = match title.filter(|value| value != &existing.title) {
                Some(title) => self
                    .store
                    .update_canvas_tab(
                        &ctx.session_id,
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
                    .unwrap_or(existing),
                None => existing,
            };
            return Ok(self.opened_result(&tab, &message));
        }
        let tab = self
            .create_tab(
                ctx,
                CanvasTabInput {
                    kind: CANVAS_KIND_BROWSER.to_string(),
                    title: title.unwrap_or_else(|| default_browser_title(&parsed)),
                    url: Some(normalized.clone()),
                    content_path: None,
                    source: CANVAS_SOURCE_AGENT.to_string(),
                },
            )
            .await?;
        Ok(self.opened_result(&tab, &message))
    }

    /// Repoint an existing browser tab in place (the agent's `show_url` +
    /// `tab_id`): same URL policy as a fresh push, artifact tabs refused.
    async fn navigate_browser_tab(
        &self,
        ctx: &ToolContext,
        tab_id: &str,
        normalized: &str,
        title: Option<String>,
        message: &str,
    ) -> Result<ToolResult> {
        let Some(existing) = self.store.get_canvas_tab(&ctx.session_id, tab_id).await? else {
            return Err(Error::Tool(format!("canvas tab '{tab_id}' is not open")));
        };
        if existing.kind != CANVAS_KIND_BROWSER {
            return Err(Error::Tool(
                "show_url with tab_id repoints an existing browser tab only".to_string(),
            ));
        }
        let tab = self
            .store
            .update_canvas_tab(
                &ctx.session_id,
                tab_id,
                CanvasTabInput {
                    kind: CANVAS_KIND_BROWSER.to_string(),
                    title: title.unwrap_or_else(|| existing.title.clone()),
                    url: Some(normalized.to_string()),
                    content_path: None,
                    source: existing.source.clone(),
                },
            )
            .await?
            .ok_or_else(|| Error::Tool(format!("canvas tab '{tab_id}' is not open")))?;
        Ok(self.opened_result(&tab, message))
    }

    /// `show_html` — cap-checked document, written into the canvas dir and
    /// loaded by the desktop as its own page (framed `sandbox="allow-scripts"`,
    /// so it runs on an opaque origin rather than the app's).
    async fn show_html(
        &self,
        ctx: &ToolContext,
        html: Option<&str>,
        title: Option<String>,
    ) -> Result<ToolResult> {
        let Some(html) = html else {
            return Err(Error::Tool(
                "canvas show_html needs `html` (a self-contained document)".to_string(),
            ));
        };
        let max = self.config.canvas.max_html_chars;
        if html.chars().count() > max {
            return Err(Error::Tool(format!(
                "canvas show_html body is {} chars; the cap is {max}. Split the document or \
                 write it to a workspace file and use show_file instead.",
                html.chars().count()
            )));
        }
        let tab = self
            .create_tab(
                ctx,
                CanvasTabInput {
                    kind: CANVAS_KIND_HTML.to_string(),
                    title: title.unwrap_or_else(|| "HTML document".to_string()),
                    url: None,
                    content_path: None,
                    source: CANVAS_SOURCE_AGENT.to_string(),
                },
            )
            .await?;
        // The row exists; write the bytes and point the row at them. A failed
        // write removes the row so no artifact-less tab lingers.
        let file_name = format!("{}.html", tab.id);
        let absolute = canvas_artifact_dir(&ctx.workspace, &ctx.session_id).join(&file_name);
        if let Err(error) = write_artifact(&absolute, html.as_bytes()) {
            let _ = self.store.delete_canvas_tab(&ctx.session_id, &tab.id).await;
            return Err(Error::Tool(format!(
                "failed to store canvas artifact: {error}"
            )));
        }
        let content_path = shared::canvas::canvas_content_path(&ctx.session_id, &file_name);
        self.store
            .update_canvas_tab(
                &ctx.session_id,
                &tab.id,
                CanvasTabInput {
                    kind: CANVAS_KIND_HTML.to_string(),
                    title: tab.title.clone(),
                    url: None,
                    content_path: Some(content_path.clone()),
                    source: CANVAS_SOURCE_AGENT.to_string(),
                },
            )
            .await?;
        Ok(self.opened_result(
            &tab,
            &format!(
                "HTML artifact open: {content_path} ({} chars)",
                html.chars().count()
            ),
        ))
    }

    /// `show_file` — resolve a workspace file (uniform path-safety dialect),
    /// classify its kind by extension, copy it into the canvas dir, open the
    /// tab.
    async fn show_file(
        &self,
        ctx: &ToolContext,
        path: Option<&str>,
        title: Option<String>,
    ) -> Result<ToolResult> {
        let Some(raw_path) = path.map(str::trim).filter(|value| !value.is_empty()) else {
            return Err(Error::Tool(
                "canvas show_file needs a workspace-relative `path`".to_string(),
            ));
        };
        // Absolute inputs stay absolute so the resolver's containment check
        // denies them with the uniform outside-workspace dialect (the
        // read/glob behavior); relatives resolve against the workspace.
        let resolved = resolve_workspace_file(&ctx.workspace, Path::new(raw_path))?;
        let kind = kind_for_extension(&resolved).to_string();
        let meta = tokio::fs::metadata(&resolved)
            .await
            .map_err(|error| Error::Tool(format!("failed to stat '{}': {error}", raw_path)))?;
        if !meta.is_file() {
            return Err(Error::Tool(format!("'{}' is not a regular file", raw_path)));
        }
        if meta.len() as usize > CANVAS_MAX_ARTIFACT_BYTES {
            return Err(Error::Tool(format!(
                "'{}' is {} bytes; canvas artifacts are capped at {CANVAS_MAX_ARTIFACT_BYTES}",
                raw_path,
                meta.len()
            )));
        }
        let tab = self
            .create_tab(
                ctx,
                CanvasTabInput {
                    kind: kind.clone(),
                    title: title.unwrap_or_else(|| {
                        resolved
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| raw_path.to_string())
                    }),
                    url: None,
                    content_path: None,
                    source: CANVAS_SOURCE_AGENT.to_string(),
                },
            )
            .await?;
        let bytes = tokio::fs::read(&resolved)
            .await
            .map_err(|error| Error::Tool(format!("failed to read '{}': {error}", raw_path)))?;
        let extension = resolved
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default();
        let file_name = format!("{}{extension}", tab.id);
        let absolute = canvas_artifact_dir(&ctx.workspace, &ctx.session_id).join(&file_name);
        if let Err(error) = write_artifact(&absolute, &bytes) {
            let _ = self.store.delete_canvas_tab(&ctx.session_id, &tab.id).await;
            return Err(Error::Tool(format!(
                "failed to store canvas artifact: {error}"
            )));
        }
        let content_path = shared::canvas::canvas_content_path(&ctx.session_id, &file_name);
        self.store
            .update_canvas_tab(
                &ctx.session_id,
                &tab.id,
                CanvasTabInput {
                    kind,
                    title: tab.title.clone(),
                    url: None,
                    content_path: Some(content_path.clone()),
                    source: CANVAS_SOURCE_AGENT.to_string(),
                },
            )
            .await?;
        Ok(self.opened_result(
            &tab,
            &format!("Artifact open: {content_path} (from '{raw_path}')"),
        ))
    }

    /// `close` — one tab by id (close-all is operator-only). Two guards, both
    /// born from the voxelcraft e2e: a run closed the tab it had published
    /// moments earlier and the operator's canvas went blank. (1) The agent
    /// cannot close *every* tab in one call — that strips the operator's
    /// whole panel and no agent workflow needs it (`show_url` with `tab_id`
    /// navigates a pane in place). (2) A just-published tab is refused unless
    /// `force` confirms — closing seconds after `show_*` is how a restart-
    /// minded model destroys work the operator is looking at. Tabs'
    /// artifact files go with the rows (the retention lifecycle).
    async fn close(
        &self,
        ctx: &ToolContext,
        tab_id: Option<&str>,
        force: bool,
    ) -> Result<ToolResult> {
        let Some(id) = tab_id.map(str::trim).filter(|value| !value.is_empty()) else {
            let open = self.store.list_canvas_tabs(&ctx.session_id).await?;
            return Err(Error::Tool(format!(
                "close needs a `tab_id` — closing every tab strips the operator's whole \
                 canvas. Close a specific tab by id (see `list`: {} open), navigate an \
                 existing pane in place with show_url + tab_id, or leave cleanup to the \
                 operator.",
                open.len()
            )));
        };
        let Some(tab) = self.store.get_canvas_tab(&ctx.session_id, id).await? else {
            return Err(Error::Tool(format!("canvas tab '{id}' is not open")));
        };
        let age = chrono::Utc::now() - tab.created_at;
        if !force
            && tab.source == CANVAS_SOURCE_AGENT
            && age < chrono::Duration::seconds(FRESH_TAB_CLOSE_WINDOW_SECS)
        {
            return Err(Error::Tool(format!(
                "tab '{id}' ({}) was published {}s ago — closing a surface right after \
                 showing it usually destroys work the operator is looking at. If the tab \
                 is genuinely stale or a duplicate, retry with `force: true`.",
                tab.title,
                age.num_seconds()
            )));
        }
        if !self.store.delete_canvas_tab(&ctx.session_id, id).await? {
            return Err(Error::Tool(format!("canvas tab '{id}' is not open")));
        }
        if let Some(content_path) = &tab.content_path {
            remove_artifact(&ctx.workspace, content_path);
        }
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: "Closed 1 canvas tab.".to_string(),
            error: None,
            data: Some(json!({
                "canvas_updated": CanvasUpdateEvent {
                    action: "close".to_string(),
                    tab_id: Some(id.to_string()),
                    kind: None,
                    title: None,
                }
            })),
        })
    }

    /// `list` — compact one-line-per-tab listing of the open tabs.
    async fn list(&self, ctx: &ToolContext) -> Result<ToolResult> {
        let tabs = self.store.list_canvas_tabs(&ctx.session_id).await?;
        if tabs.is_empty() {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: "No canvas tabs are open.".to_string(),
                error: None,
                data: None,
            });
        }
        let lines = tabs
            .iter()
            .map(|tab| {
                let target = tab
                    .url
                    .as_deref()
                    .unwrap_or(tab.content_path.as_deref().unwrap_or("(no source)"));
                format!("- {} [{}] {} — {target}", tab.id, tab.kind, tab.title)
            })
            .collect::<Vec<_>>();
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: format!("{} open canvas tab(s):\n{}", tabs.len(), lines.join("\n")),
            error: None,
            data: None,
        })
    }

    /// Insert the row (with the input title pre-normalized by the store
    /// boundary), then enforce `[canvas] tab_retention` — pruning returns the
    /// evicted rows so their artifact files go too.
    async fn create_tab(
        &self,
        ctx: &ToolContext,
        input: CanvasTabInput,
    ) -> Result<shared::canvas::CanvasTab> {
        let tab = self.store.create_canvas_tab(&ctx.session_id, input).await?;
        if self.config.canvas.tab_retention > 0 {
            match self
                .store
                .prune_canvas_tabs(&ctx.session_id, self.config.canvas.tab_retention)
                .await
            {
                Ok(pruned) => {
                    for evicted in pruned {
                        if let Some(content_path) = &evicted.content_path {
                            remove_artifact(&ctx.workspace, content_path);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(?error, "canvas tab retention prune failed (best-effort)");
                }
            }
        }
        Ok(tab)
    }

    fn opened_result(&self, tab: &shared::canvas::CanvasTab, message: &str) -> ToolResult {
        let operator_note = "Opened in the Canvas panel";
        ToolResult {
            tool_name: self.name().to_string(),
            output: format!(
                "{message} (tab {tab_id}; {operator_note}).",
                tab_id = tab.id
            ),
            error: None,
            data: Some(json!({
                "canvas_updated": CanvasUpdateEvent {
                    action: format!("show_{}", tab_kind_action(&tab.kind)),
                    tab_id: Some(tab.id.clone()),
                    kind: Some(tab.kind.clone()),
                    title: Some(tab.title.clone()),
                }
            })),
        }
    }
}

/// The action suffix for the update event: browser tabs came from `show_url`,
/// everything else from `show_html`/`show_file`.
fn tab_kind_action(kind: &str) -> &'static str {
    match kind {
        CANVAS_KIND_BROWSER => "url",
        CANVAS_KIND_HTML => "html",
        _ => "file",
    }
}

/// Write artifact bytes (creating the canvas dir), blocking work off the async
/// path.
fn write_artifact(absolute: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = absolute.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(absolute, bytes)
}

/// Best-effort unlink of an artifact file; missing files are the quiet case.
fn remove_artifact(workspace: &Path, content_path: &str) {
    if let Some(absolute) = shared::canvas::resolve_canvas_artifact(workspace, content_path) {
        if let Err(error) = std::fs::remove_file(&absolute) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(?error, path = %absolute.display(), "failed to remove canvas artifact file");
            }
        }
    }
}

/// Resolve a `show_file` path against the workspace with the uniform
/// write-surface dialect (`resolves outside workspace` / `does not exist in
/// workspace`), traversal- and symlink-safe. Canvas artifacts stay
/// workspace-scoped even though the file tools' reads are free — this
/// surface serves generated content, not arbitrary disk reads.
fn resolve_workspace_file(workspace: &Path, relative: &Path) -> Result<PathBuf> {
    let full_path = if relative.is_absolute() {
        relative.to_path_buf()
    } else {
        workspace.join(relative)
    };
    if full_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(Error::Tool(format!(
            "Path '{}' resolves outside workspace",
            relative.display()
        )));
    }
    let canon_workspace = workspace.canonicalize().map_err(|error| {
        Error::Tool(format!(
            "Cannot resolve workspace '{}': {error}",
            workspace.display()
        ))
    })?;
    let canon_path = match full_path.canonicalize() {
        Ok(canon_path) => canon_path,
        Err(_) => {
            // Classify outside-vs-missing from the nearest existing ancestor
            // (canonicalized), so symlinked roots classify correctly.
            let outside = full_path
                .ancestors()
                .skip(1)
                .find_map(|ancestor| ancestor.canonicalize().ok())
                .is_some_and(|canonical| !canonical.starts_with(&canon_workspace));
            return Err(if outside {
                Error::Tool(format!(
                    "Path '{}' resolves outside workspace",
                    relative.display()
                ))
            } else {
                Error::Tool(format!(
                    "Path '{}' does not exist in workspace",
                    relative.display()
                ))
            });
        }
    };
    if !canon_path.starts_with(&canon_workspace) {
        return Err(Error::Tool(format!(
            "Path '{}' resolves outside workspace",
            relative.display()
        )));
    }
    Ok(canon_path)
}

/// Classify a file's canvas kind by extension. Unknown extensions stay
/// visible as a `file` tab (metadata + external open) rather than erroring —
/// the plan's office-document row: honest scope, no in-app render.
fn kind_for_extension(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" | "mdx" => CANVAS_KIND_MARKDOWN,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "bmp" => CANVAS_KIND_IMAGE,
        "pdf" => CANVAS_KIND_PDF,
        "html" | "htm" => CANVAS_KIND_HTML,
        _ => CANVAS_KIND_FILE,
    }
}

#[async_trait]
impl Tool for CanvasTool {
    fn name(&self) -> &str {
        "canvas"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Open a surface in the operator's Canvas panel so they can see it live. A desktop \
             `show_*` opens/focuses the Canvas panel on the new tab; the operator can close it. \
             When the operator wants a live view, start the server yourself (background \
             `process_exec`, bind 127.0.0.1, convention port 4173) and call `show_url` — do not \
             paste the URL in chat. Use when the user should SEE something you built or found: \
             `show_url` points a browser pane at a local dev server you started (e.g. after \
             scaffolding a web app); an open browser tab already at that URL is reused, and \
             `tab_id` repoints one browser tab in place. `show_html` renders a complete HTML \
             document you generated (a report, a diagram, a mock) as its own page — inline script \
             and `https://` library imports both load, so it does not need its libraries inlined; \
             `show_file` displays a workspace file (markdown report, image, PDF). Also `list` \
             (open tabs) and `close` (one tab by id — never close a tab right after publishing \
             it; surfaces are the operator's view). Titles are short tab labels.",
            json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["show_url", "show_html", "show_file", "close", "list"],
                        "description": "The surface action to perform."
                    },
                    "url": {
                        "type": "string",
                        "description": "show_url only: the http/https URL (loopback by default)."
                    },
                    "html": {
                        "type": "string",
                        "description": "show_html only: the complete HTML document, as one file. It is served as its own page, so inline script and https:// library imports both work; past the [canvas] max_html_chars cap (256 KiB by default) write the file and use show_file instead."
                    },
                    "path": {
                        "type": "string",
                        "description": "show_file only: workspace-relative file path."
                    },
                    "tab_id": {
                        "type": "string",
                        "description": "show_url and close: an open canvas tab id. show_url repoints that browser tab in place; close requires it."
                    },
                    "force": {
                        "type": "boolean",
                        "description": "close only: confirm closing a tab published moments ago."
                    },
                    "title": {
                        "type": "string",
                        "description": "Optional short tab label. Defaults are sensible per action."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        )
        .with_short_description(
            "Show a URL, HTML doc, or workspace file in the operator's Canvas panel.",
        )
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let action = params
            .get("action")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Error::Tool("canvas needs an `action`".to_string()))?;
        let title = params
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty());
        let force = params
            .get("force")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        match action {
            "show_url" => {
                self.show_url(
                    &ctx,
                    param_str(&params, "url"),
                    title,
                    param_str(&params, "tab_id"),
                )
                .await
            }
            "show_html" => self.show_html(&ctx, param_str(&params, "html"), title).await,
            "show_file" => self.show_file(&ctx, param_str(&params, "path"), title).await,
            "close" => self.close(&ctx, param_str(&params, "tab_id"), force).await,
            "list" => self.list(&ctx).await,
            other => Err(Error::Tool(format!(
                "unknown canvas action '{other}' (expected show_url, show_html, show_file, close, list)"
            ))),
        }
    }
}

fn param_str<'a>(params: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(serde_json::Value::as_str)
}

/// Factory for the canvas tool. Registered by the runtime facade when
/// `[canvas] enabled` AND `[agent.loop] canvas_tool` are both on (the
/// defaults).
pub fn canvas_tools(store: Arc<Store>, config: Arc<config::Config>) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(CanvasTool::new(store, config))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::canvas::{
        resolve_canvas_artifact, CANVAS_KIND_BROWSER, CANVAS_KIND_IMAGE, CANVAS_KIND_MARKDOWN,
    };
    use tempfile::tempdir;

    fn tool_config(allowed_hosts: &[&str]) -> Arc<config::Config> {
        let mut config = config::Config::default();
        config.canvas.allowed_hosts = allowed_hosts.iter().map(|host| host.to_string()).collect();
        Arc::new(config)
    }

    async fn seeded_tool(allowed_hosts: &[&str]) -> (tempfile::TempDir, CanvasTool, ToolContext) {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        store
            .create_session("s1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let workspace = dir.path().to_path_buf();
        let tool = CanvasTool::new(Arc::clone(&store), tool_config(allowed_hosts));
        let ctx = ToolContext {
            session_id: "s1".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace,
            config: tool_config(allowed_hosts),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        };
        (dir, tool, ctx)
    }

    fn update_event(result: &ToolResult) -> CanvasUpdateEvent {
        serde_json::from_value(
            result
                .data
                .as_ref()
                .and_then(|data| data.get("canvas_updated"))
                .cloned()
                .expect("canvas_updated side-channel payload"),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn show_url_admits_loopback_and_carries_the_side_channel() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        let result = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://localhost:5173", "title": "Vite"}),
            )
            .await
            .unwrap();
        assert!(result
            .output
            .contains("Browser tab open: http://localhost:5173"));
        let event = update_event(&result);
        assert_eq!(event.action, "show_url");
        assert_eq!(event.kind.as_deref(), Some(CANVAS_KIND_BROWSER));
        assert_eq!(event.title.as_deref(), Some("Vite"));
        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url.as_deref(), Some("http://localhost:5173/"));
    }

    #[tokio::test]
    async fn show_url_rejects_non_loopback_hosts_unless_allowlisted() {
        let (_dir, tool, ctx) = seeded_tool(&["staging.internal"]).await;
        let err = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://example.com"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loopback-only"), "{err}");

        let ok = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://staging.internal:8000"}),
            )
            .await
            .unwrap();
        assert!(ok.output.contains("staging.internal"));

        let err = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://staging.internal.evil.com"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loopback-only"), "{err}");

        let err = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "file:///etc/passwd"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("http/https"), "{err}");
    }

    #[tokio::test]
    async fn show_url_reuses_a_tab_already_at_the_url_and_repoints_a_named_one() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        let first = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://127.0.0.1:4173/oxagent"}),
            )
            .await
            .unwrap();
        let event = update_event(&first);
        let first_id = event.tab_id.clone().expect("tab id");
        assert_eq!(event.title.as_deref(), Some("127.0.0.1:4173/oxagent"));
        assert!(
            first.output.contains("Opened in the Canvas panel"),
            "{}",
            first.output
        );

        // The same URL again focuses the open tab instead of forking a row.
        let again = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_url", "url": "http://127.0.0.1:4173/oxagent", "title": "Site"}),
            )
            .await
            .unwrap();
        assert_eq!(
            update_event(&again).tab_id.as_deref(),
            Some(first_id.as_str())
        );
        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 1, "one tab per URL");

        // tab_id repoints that browser tab in place instead of adding one.
        let navigated = tool
            .execute(
                ctx.clone(),
                json!({
                    "action": "show_url",
                    "url": "http://127.0.0.1:4173/other",
                    "tab_id": first_id
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            update_event(&navigated).tab_id.as_deref(),
            Some(first_id.as_str())
        );
        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url.as_deref(), Some("http://127.0.0.1:4173/other"));

        // An artifact tab cannot be navigated as a URL pane; unknown ids error.
        tool.execute(
            ctx.clone(),
            json!({"action": "show_html", "html": "<p>x</p>"}),
        )
        .await
        .unwrap();
        let artifact_id = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap()
            .into_iter()
            .find(|tab| tab.kind == CANVAS_KIND_HTML)
            .map(|tab| tab.id)
            .expect("html tab");
        let err = tool
            .execute(
                ctx.clone(),
                json!({
                    "action": "show_url",
                    "url": "http://127.0.0.1:4173/x",
                    "tab_id": artifact_id
                }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("browser tab"), "{err}");
        let err = tool
            .execute(
                ctx.clone(),
                json!({
                    "action": "show_url",
                    "url": "http://127.0.0.1:4173/x",
                    "tab_id": "nope"
                }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not open"), "{err}");
    }

    #[tokio::test]
    async fn show_html_caps_bodies_and_writes_the_artifact() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        let result = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_html", "html": "<h1>Hello</h1>", "title": "Report"}),
            )
            .await
            .unwrap();
        assert!(result.output.contains("HTML artifact open"));
        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 1);
        let content_path = tabs[0].content_path.clone().expect("artifact path");
        let resolved =
            resolve_canvas_artifact(&ctx.workspace, &content_path).expect("artifact resolves");
        let body = std::fs::read_to_string(&resolved).unwrap();
        assert_eq!(body, "<h1>Hello</h1>");

        // Over the cap: rejected, nothing persisted.
        let mut config = (*tool_config(&[])).clone();
        config.canvas.max_html_chars = 8;
        let capped = CanvasTool::new(Arc::clone(&tool.store), Arc::new(config));
        let err = capped
            .execute(ctx, json!({"action": "show_html", "html": "abcdefghi"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cap is 8"), "{err}");
    }

    #[tokio::test]
    async fn show_file_classifies_copies_and_rejects_outside_paths() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        std::fs::write(ctx.workspace.join("report.md"), "# Report").unwrap();
        std::fs::write(ctx.workspace.join("chart.png"), b"png-bytes").unwrap();
        std::fs::write(ctx.workspace.join("notes.docx"), b"office").unwrap();

        let md = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_file", "path": "report.md"}),
            )
            .await
            .unwrap();
        assert!(md.output.contains("report.md"), "{}", md.output);
        let png = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_file", "path": "./chart.png"}),
            )
            .await
            .unwrap();
        let docx = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_file", "path": "notes.docx"}),
            )
            .await
            .unwrap();

        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].kind, CANVAS_KIND_MARKDOWN);
        assert_eq!(tabs[1].kind, CANVAS_KIND_IMAGE);
        assert_eq!(
            tabs[2].kind, CANVAS_KIND_FILE,
            "office docs stay visible as file tabs"
        );
        // The copies land in the canvas dir and resolve.
        for tab in &tabs {
            let content_path = tab.content_path.as_deref().expect("copied artifact");
            assert!(
                resolve_canvas_artifact(&ctx.workspace, content_path).is_some(),
                "{content_path} must resolve"
            );
        }

        // Uniform denial dialect: traversal and outside absolutes.
        for bad in ["../escape.md", "/etc/passwd"] {
            let err = tool
                .execute(ctx.clone(), json!({"action": "show_file", "path": bad}))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("resolves outside workspace"),
                "{bad}: {err}"
            );
        }
        let err = tool
            .execute(
                ctx.clone(),
                json!({"action": "show_file", "path": "missing.md"}),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("does not exist in workspace"),
            "{err}"
        );
        let _ = (png, docx);
    }

    #[tokio::test]
    async fn close_guards_fresh_and_close_all_but_force_and_operator_tabs_pass() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        std::fs::write(ctx.workspace.join("a.md"), "a").unwrap();
        tool.execute(ctx.clone(), json!({"action": "show_file", "path": "a.md"}))
            .await
            .unwrap();
        tool.execute(
            ctx.clone(),
            json!({"action": "show_html", "html": "<p>b</p>"}),
        )
        .await
        .unwrap();

        let listing = tool
            .execute(ctx.clone(), json!({"action": "list"}))
            .await
            .unwrap();
        assert_eq!(
            listing.output.lines().count(),
            3,
            "both tabs listed one-per-line: {}",
            listing.output
        );

        // Close-all is operator-only: the agent must name a tab, and the
        // refusal leaves every tab in place.
        let err = tool
            .execute(ctx.clone(), json!({"action": "close"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("needs a `tab_id`"), "{err}");
        assert_eq!(
            tool.store
                .list_canvas_tabs(&"s1".to_string())
                .await
                .unwrap()
                .len(),
            2
        );

        // The voxelcraft failure shape: closing a tab seconds after publishing
        // it is refused unless `force` confirms; force closes and unlinks the
        // artifact.
        let tabs = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        let fresh = tabs[0].clone();
        let err = tool
            .execute(ctx.clone(), json!({"action": "close", "tab_id": fresh.id}))
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("published"), "{message}");
        assert!(message.contains("force"), "{message}");
        let closed = tool
            .execute(
                ctx.clone(),
                json!({"action": "close", "tab_id": fresh.id, "force": true}),
            )
            .await
            .unwrap();
        assert!(closed.output.contains("Closed 1"));
        let remaining = tool
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        if let Some(path) = &fresh.content_path {
            assert!(resolve_canvas_artifact(&ctx.workspace, path).is_none());
        }
        let survivor = remaining[0].content_path.as_deref().unwrap();
        assert!(resolve_canvas_artifact(&ctx.workspace, survivor).is_some());

        // Operator-published tabs close without force — the guard targets the
        // agent destroying its own fresh surfaces, not the operator's.
        let operator_tab = tool
            .store
            .create_canvas_tab(
                &"s1".to_string(),
                shared::canvas::CanvasTabInput {
                    kind: CANVAS_KIND_BROWSER.to_string(),
                    title: "operator".to_string(),
                    url: Some("http://localhost:8123".to_string()),
                    content_path: None,
                    source: shared::canvas::CANVAS_SOURCE_OPERATOR.to_string(),
                },
            )
            .await
            .unwrap();
        let ok = tool
            .execute(
                ctx.clone(),
                json!({"action": "close", "tab_id": operator_tab.id}),
            )
            .await
            .unwrap();
        assert!(ok.output.contains("Closed 1"));

        // Closing an unknown tab is a model-visible error, not a silent ok.
        let err = tool
            .execute(ctx, json!({"action": "close", "tab_id": "nope"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not open"), "{err}");
    }

    #[tokio::test]
    async fn retention_prunes_the_oldest_tabs_and_unlinks_their_artifacts() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        let mut config = (*tool_config(&[])).clone();
        config.canvas.tab_retention = 2;
        let capped = CanvasTool::new(Arc::clone(&tool.store), Arc::new(config));
        for index in 0..4 {
            capped
                .execute(
                    ctx.clone(),
                    json!({"action": "show_html", "html": format!("<p>{index}</p>"), "title": format!("t{index}")}),
                )
                .await
                .unwrap();
        }
        let tabs = capped
            .store
            .list_canvas_tabs(&"s1".to_string())
            .await
            .unwrap();
        assert_eq!(tabs.len(), 2, "retention keeps the newest 2");
        assert_eq!(tabs[0].title, "t2");
        assert_eq!(tabs[1].title, "t3");
        // Only the survivors' artifacts remain on disk.
        let canvas_dir = shared::canvas::canvas_artifact_dir(&ctx.workspace, "s1");
        let files: Vec<_> = std::fs::read_dir(&canvas_dir).unwrap().collect();
        assert_eq!(files.len(), 2, "pruned artifacts were unlinked");
    }

    #[tokio::test]
    async fn unknown_action_and_missing_fields_error_clearly() {
        let (_dir, tool, ctx) = seeded_tool(&[]).await;
        let err = tool
            .execute(ctx.clone(), json!({"action": "explode"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown canvas action"), "{err}");
        let err = tool
            .execute(ctx.clone(), json!({"action": "show_url"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("needs a `url`"), "{err}");
        let err = tool
            .execute(ctx.clone(), json!({"action": "show_html"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("needs `html`"), "{err}");
        let err = tool
            .execute(ctx.clone(), json!({"action": "show_file"}))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("needs a workspace-relative `path`"),
            "{err}"
        );
        let err = tool.execute(ctx, json!({})).await.unwrap_err();
        assert!(err.to_string().contains("needs an `action`"), "{err}");
    }

    #[tokio::test]
    async fn short_description_is_present_for_the_distilled_index() {
        let (_dir, tool, _ctx) = seeded_tool(&[]).await;
        let schema = tool.schema();
        assert!(
            schema
                .short_description
                .is_some_and(|line| !line.trim().is_empty()),
            "canvas must carry a distilled one-line description"
        );
    }
}
