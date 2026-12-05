//! Canvas panel routes — the operator surface for the desktop Canvas panel
//! and any REST client: snapshot (`GET`), operator push (`POST`), close/clear
//! (`DELETE`), artifact bytes (`GET …/raw`, JSON base64) and the loadable
//! artifact document (`GET /api/v1/canvas/artifacts/…` — ticket-gated and
//! outside the API-key gate, because a framed document cannot send an
//! `Authorization` header). Reads reduce through
//! `runtime::canvas::CanvasService`, the same boundary the agent's `canvas`
//! tool writes through, so the surfaces can't drift.

use super::{json_error, json_error_message, json_not_found, json_response, TransportState};
use crate::canvas_tickets::ArtifactScope;
use crate::http::project_explorer::resolve_workspace;
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use shared::canvas::{CanvasTab, CANVAS_KIND_BROWSER};

#[derive(Debug, Serialize)]
struct CanvasSnapshotResponse {
    session_id: String,
    tabs: Vec<CanvasTabView>,
    tab_count: usize,
}

/// One tab as the panel consumes it: the durable row, plus the ticket the
/// desktop loads an artifact document with. Browser tabs have no artifact
/// bytes, so they carry no ticket.
#[derive(Debug, Serialize)]
struct CanvasTabView {
    #[serde(flatten)]
    tab: CanvasTab,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_path: Option<String>,
}

#[derive(Debug, Serialize)]
struct CanvasTabResponse {
    session_id: String,
    /// The pushed tab carries the same shape the snapshot serves, including the
    /// ticket an artifact document loads through. A quiet push (the compare
    /// stage's) never re-reads the snapshot, so the ticket has to ride the push
    /// itself — without it every panel is skipped as unloadable.
    tab: CanvasTabView,
}

#[derive(Debug, Serialize)]
struct CanvasClearedResponse {
    session_id: String,
    cleared: usize,
}

#[derive(Debug, Serialize)]
struct CanvasRawResponse {
    session_id: String,
    tab_id: String,
    kind: String,
    title: String,
    content_path: String,
    mime: String,
    size: usize,
    /// The artifact bytes, base64 (standard alphabet, padded). The client
    /// turns this into a blob URL — the gateway token never enters an
    /// element attribute.
    data_base64: String,
}

/// One benchmark cell artifact, addressed for a canvas push: the run, the cell,
/// and the artifact's workspace-relative path inside it.
#[derive(Debug, Deserialize)]
pub(super) struct CanvasBenchmarkArtifactRef {
    run_id: String,
    task_run_id: String,
    path: String,
}

/// POST body — the operator push. Same action vocabulary as the agent tool's
/// `show_url`/`show_file`; the source is stamped `operator`. For `show_url`,
/// `tab_id` navigates an existing browser tab in place (the desktop's URL
/// bar) instead of opening a new one.
#[derive(Debug, Deserialize)]
pub(super) struct CanvasPushRequest {
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tab_id: Option<String>,
    /// `show_benchmark_artifact`: what to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    benchmark_artifact: Option<CanvasBenchmarkArtifactRef>,
}

/// A canvas tab row records a benchmark page's scope in its `url` column —
/// the one free text field on the row, unused for document tabs. It names the
/// run, the cell, and the path inside the cell directory, separated by unit
/// separators because a cell id already contains `:` and task names may too.
const CANVAS_SCOPE_BENCHMARK_ARTIFACT: &str = "benchmark-artifact:";
const CANVAS_SCOPE_SEPARATOR: char = '\u{1f}';

/// Decode a tab row's scope: `(run_id, task_run_id, path)`.
fn scope_ref(url: &str) -> Option<(&str, &str, &str)> {
    let rest = url.strip_prefix(CANVAS_SCOPE_BENCHMARK_ARTIFACT)?;
    let mut parts = rest.split(CANVAS_SCOPE_SEPARATOR);
    let run_id = parts.next()?;
    let task_run_id = parts.next()?;
    let path = parts.next()?;
    (!run_id.is_empty() && !task_run_id.is_empty() && !path.is_empty()).then_some((
        run_id,
        task_run_id,
        path,
    ))
}

/// `GET /api/v1/sessions/:id/canvas` — tab snapshot (late join / refresh /
/// reopen).
pub(super) async fn get_canvas_tabs(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    match state
        .runtime
        .services()
        .canvas()
        .snapshot(&session_id)
        .await
    {
        Ok(tabs) => {
            let tab_count = tabs.len();
            let tabs = tabs
                .into_iter()
                .map(|tab| {
                    // Browser tabs have no artifact bytes to load, so they
                    // carry no ticket.
                    let artifact_token = (tab.kind != CANVAS_KIND_BROWSER).then(|| {
                        // A benchmark page's scope is recorded on its row. The
                        // ticket is minted per snapshot, so re-deriving the cell
                        // here is what keeps `./vendor/…` resolving after a
                        // panel reload instead of degrading to a plain document
                        // whose imports 404.
                        match tab.url.as_deref().and_then(scope_ref) {
                            Some((run_id, task_run_id, page)) => {
                                state.canvas_tickets.mint_for_cell(
                                    &session_id,
                                    &tab.id,
                                    runtime::benchmarks::artifacts::cell_dir(
                                        state.benchmark_artifacts_root.as_ref(),
                                        run_id,
                                        task_run_id,
                                    ),
                                    page.to_string(),
                                )
                            }
                            None => state.canvas_tickets.mint(&session_id, &tab.id),
                        }
                    });
                    CanvasTabView {
                        artifact_path: tab
                            .url
                            .as_deref()
                            .and_then(scope_ref)
                            .map(|(_, _, page)| page.to_string()),
                        tab,
                        artifact_token,
                    }
                })
                .collect();
            json_response(CanvasSnapshotResponse {
                session_id,
                tabs,
                tab_count,
            })
        }
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/canvas` — operator push (open a tab without a
/// model turn).
pub(super) async fn push_canvas_tab(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(request): Json<CanvasPushRequest>,
) -> Response {
    // `[canvas] enabled = false` keeps the agent tool unregistered AND
    // refuses new operator pushes (reads still serve existing rows so an
    // operator can survey and clear what older sessions left).
    if !state.runtime.generation().config.canvas.enabled {
        return json_error(
            axum::http::StatusCode::NOT_FOUND,
            "`[canvas] enabled = false` — the canvas surface is disabled.".to_string(),
        );
    }
    let canvas = state.runtime.services().canvas();
    // Set by `show_benchmark_artifact`: a page that imports neighbours from its
    // captured directory (`./fixtures/…/vendor/…`) needs the ticket to name
    // that directory, so the document route can serve the imports beside it.
    let mut cell_scope: Option<(std::path::PathBuf, String)> = None;
    let result = match request.action.as_str() {
        "show_url" => {
            let Some(url) = request
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            else {
                return json_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    "canvas push action show_url needs `url`".to_string(),
                );
            };
            match request
                .tab_id
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                Some(tab_id) => canvas.navigate_url(&session_id, tab_id, url).await,
                None => canvas.push_url(&session_id, url, request.title).await,
            }
        }
        "show_file" => {
            let Some(path) = request
                .path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            else {
                return json_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    "canvas push action show_file needs `path`".to_string(),
                );
            };
            let workspace = match resolve_workspace(&state, &session_id).await {
                Ok(workspace) => workspace,
                Err(response) => return response,
            };
            canvas
                .push_file(&session_id, &workspace, path, request.title)
                .await
        }
        "show_benchmark_artifact" => {
            // The artifact lives outside the session workspace (captured under
            // the config dir), so this action reads it through the artifact
            // store rather than the workspace path dialect — the same guarded
            // reader the artifacts routes use, never a raw path.
            let Some(reference) = request.benchmark_artifact else {
                return json_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    "canvas push action show_benchmark_artifact needs `benchmark_artifact`"
                        .to_string(),
                );
            };
            let workspace = match resolve_workspace(&state, &session_id).await {
                Ok(workspace) => workspace,
                Err(response) => return response,
            };
            let (bytes, mime) = match runtime::benchmarks::artifacts::read_cell_artifact(
                state.benchmark_artifacts_root.as_ref(),
                &reference.run_id,
                &reference.task_run_id,
                &reference.path,
            ) {
                Ok(artifact) => artifact,
                Err(error) => return json_error_message(error),
            };
            // The document route will serve this page and anything it imports
            // from the same captured cell directory.
            cell_scope = Some((
                runtime::benchmarks::artifacts::cell_dir(
                    state.benchmark_artifacts_root.as_ref(),
                    &reference.run_id,
                    &reference.task_run_id,
                ),
                reference.path.clone(),
            ));
            let default_title = std::path::Path::new(&reference.path)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| reference.path.clone());
            let title = request.title.unwrap_or(default_title);
            let extension = std::path::Path::new(&reference.path)
                .extension()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_else(|| "txt".to_string());
            // A voxel artifact opens as the fixture's viewer page (one renderer
            // for both hosts); anything else keeps its own type so the panel's
            // existing markdown/image/file treatments apply.
            let (kind, extension, payload) = match mime.as_str() {
                "application/json" => match runtime::benchmarks::artifacts::voxel_viewer_document(
                    &String::from_utf8_lossy(&bytes),
                    &title,
                ) {
                    Some(document) => ("html", "html".to_string(), document.into_bytes()),
                    None => ("file", extension, bytes),
                },
                "image/svg+xml" => ("image", "svg".to_string(), bytes),
                // A page the model wrote (the three.js/showcase shape) opens as a
                // document: canvas html tabs run sandboxed under their own CSP,
                // which allows `https:` — so a pinned CDN library loads.
                "text/html" => ("html", "html".to_string(), bytes),
                "text/markdown" => ("markdown", "md".to_string(), bytes),
                _ => ("file", extension, bytes),
            };
            // The scope travels with the row so every later snapshot can
            // re-mint a cell-scoped ticket: a page's relative imports resolve
            // against the cell directory, and a plain ticket has none.
            let scope = format!(
                "{CANVAS_SCOPE_BENCHMARK_ARTIFACT}{}{CANVAS_SCOPE_SEPARATOR}{}{CANVAS_SCOPE_SEPARATOR}{}",
                reference.run_id, reference.task_run_id, reference.path
            );
            canvas
                .push_document(
                    &session_id,
                    &workspace,
                    kind,
                    &extension,
                    title,
                    &payload,
                    Some(&scope),
                )
                .await
        }
        other => {
            return json_error(
                axum::http::StatusCode::BAD_REQUEST,
                format!("unknown canvas push action '{other}' (expected show_url or show_file)"),
            )
        }
    };
    match result {
        Ok(tab) => {
            let artifact_token = (tab.kind != CANVAS_KIND_BROWSER).then(|| match cell_scope {
                Some((dir, page)) => {
                    state
                        .canvas_tickets
                        .mint_for_cell(&session_id, &tab.id, dir, page)
                }
                None => state.canvas_tickets.mint(&session_id, &tab.id),
            });
            json_response(CanvasTabResponse {
                session_id,
                tab: CanvasTabView {
                    artifact_path: tab
                        .url
                        .as_deref()
                        .and_then(scope_ref)
                        .map(|(_, _, page)| page.to_string()),
                    tab,
                    artifact_token,
                },
            })
        }
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/canvas` — clear every tab.
pub(super) async fn clear_canvas_tabs(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(workspace) => workspace,
        Err(response) => return response,
    };
    match state
        .runtime
        .services()
        .canvas()
        .clear_tabs(&session_id, &workspace)
        .await
    {
        Ok(cleared) => json_response(CanvasClearedResponse {
            session_id,
            cleared,
        }),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/canvas/:tab_id` — close one tab.
pub(super) async fn close_canvas_tab(
    State(state): State<TransportState>,
    Path((session_id, tab_id)): Path<(String, String)>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(workspace) => workspace,
        Err(response) => return response,
    };
    match state
        .runtime
        .services()
        .canvas()
        .close_tab(&session_id, &workspace, &tab_id)
        .await
    {
        Ok(true) => {
            // A closed tab's ticket stops serving, so the credential's life
            // matches the row's.
            state.canvas_tickets.revoke(&session_id, &tab_id);
            json_response(CanvasClearedResponse {
                session_id,
                cleared: 1,
            })
        }
        Ok(false) => json_not_found("Canvas tab", &tab_id),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/canvas/:tab_id/raw` — artifact bytes as JSON
/// base64. Every other canvas route serves rows; this one serves the bytes
/// the desktop renders (image `src`, iframe `srcdoc`, pdf object). Auth rides
/// the header; the token never appears in a URL.
pub(super) async fn get_canvas_tab_raw(
    State(state): State<TransportState>,
    Path((session_id, tab_id)): Path<(String, String)>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(workspace) => workspace,
        Err(response) => return response,
    };
    match state
        .runtime
        .services()
        .canvas()
        .artifact_bytes(&session_id, &workspace, &tab_id)
        .await
    {
        Ok(Some((tab, mime, bytes))) => json_response(CanvasRawResponse {
            data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            session_id,
            tab_id: tab.id,
            kind: tab.kind,
            title: tab.title,
            content_path: tab.content_path.unwrap_or_default(),
            mime: mime.to_string(),
            size: bytes.len(),
        }),
        Ok(None) => json_not_found("Canvas tab", &tab_id),
        Err(error) => json_error_message(error),
    }
}

/// The policy an artifact document runs under. The document is a real
/// loopback page — not an `srcdoc` inheriting the app's CSP — so this header,
/// not the app's policy, governs it: remote `https:` libraries load (the
/// reason the document is served rather than inlined) and inline script and
/// style stay allowed (a generated document is one file). `'self'` is the
/// gateway origin the document itself is served from, and it is what makes a
/// page's own relative files load: a benchmark artifact's `./vendor/three.js`
/// is a same-origin read through the ticket's scope, so a policy naming only
/// `https:` refuses the library, the module never evaluates, and the panel
/// shows an empty page with the page's HTML chrome around it. `frame-ancestors`
/// pins who may embed the document: the gateway's own pages (`'self'` — the
/// paired-phone UI frames artifacts same-origin), the desktop shell's webview
/// (`tauri://localhost` on macOS/Linux, `http://tauri.localhost` on Windows)
/// and the vite dev harness. A page elsewhere embedding a leaked artifact URL
/// is refused instead of silently rendering it as a live-ticket oracle.
/// The ticket remains the real gate — it names one tab, expires after its
/// idle window, and dies with the gateway.
const CANVAS_ARTIFACT_CSP: &str = "default-src 'none'; \
     script-src 'self' 'unsafe-inline' 'unsafe-eval' https:; \
     style-src 'self' 'unsafe-inline' https:; \
     img-src 'self' data: blob: https:; \
     media-src 'self' data: blob: https:; \
     font-src 'self' data: https:; \
     connect-src 'self' blob: https:; \
     frame-ancestors 'self' tauri://localhost http://tauri.localhost http://127.0.0.1:5173; \
     base-uri 'none'; form-action 'none'; object-src 'none'";

/// `GET /api/v1/canvas/artifacts/:session_id/:tab_id/:token` — the artifact
/// bytes as a *loadable document*, ticket-gated and outside the API-key gate:
/// a framed document cannot send an `Authorization` header, so the credential
/// rides the path. The ticket is minted per tab by the snapshot route and
/// names exactly one tab, so a leaked URL cannot be re-pointed at another
/// artifact.
///
/// The document is served from the gateway's loopback origin, but the desktop
/// frames it `sandbox`ed (opaque origin) — which keeps generated content off
/// the gateway origin, where the paired-phone web UI keeps the gateway token
/// in `localStorage`.
pub(super) async fn get_canvas_artifact_document(
    State(state): State<TransportState>,
    Path((session_id, tab_id, token)): Path<(String, String, String)>,
) -> Response {
    serve_canvas_artifact(state, session_id, tab_id, token, None, false).await
}

/// `GET /api/v1/canvas/artifacts/:session_id/:tab_id/:token/*path` — the same
/// ticket-gated document, addressed by path inside its scope.
///
/// A benchmark page that imports its vendored library (`./fixtures/…`) resolves
/// those imports against its own document URL, so the desktop asks for the page
/// at `<token>/<artifact path>` and the browser then fetches `<token>/fixtures/…`
/// from here. The ticket — not the URL — decides what may be read: a cell ticket
/// names one captured directory, and every path is resolved inside it.
pub(super) async fn get_canvas_artifact_document_path(
    State(state): State<TransportState>,
    Path((session_id, tab_id, token, path)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let opaque_origin = headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin == "null");
    serve_canvas_artifact(state, session_id, tab_id, token, Some(path), opaque_origin).await
}

async fn serve_canvas_artifact(
    state: TransportState,
    session_id: String,
    tab_id: String,
    token: String,
    path: Option<String>,
    opaque_origin: bool,
) -> Response {
    let resolved = state.canvas_tickets.resolve_scoped(&token);
    let names_this_tab = matches!(
        &resolved,
        Some((ticket_session, ticket_tab, _))
            if *ticket_session == session_id && *ticket_tab == tab_id
    );
    if !names_this_tab {
        return json_not_found("Canvas artifact", &tab_id);
    }
    let scope = resolved.map(|(_, _, scope)| scope);
    if let Some(ArtifactScope::Cell { dir, page }) = scope {
        let relative = path
            .as_deref()
            .map(|value| value.trim().trim_start_matches('/'))
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or(page);
        return match read_cell_artifact_file(&dir, &relative) {
            Ok(Some((mime, bytes))) => {
                if opaque_origin && mime != "text/javascript" {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let mut response = artifact_document_response(mime, bytes);
                // Module fetches from the sandboxed frame use Origin: null.
                // Grant reads only to JavaScript already authorized by this
                // cell ticket; never grant gateway credentials or HTML reads.
                if mime == "text/javascript" {
                    let headers = response.headers_mut();
                    headers.append(header::VARY, HeaderValue::from_static("Origin"));
                    if opaque_origin {
                        headers.insert(
                            header::ACCESS_CONTROL_ALLOW_ORIGIN,
                            HeaderValue::from_static("null"),
                        );
                    }
                }
                response
            }
            Ok(None) => json_not_found("Canvas artifact", &relative),
            Err(message) => json_error(StatusCode::BAD_REQUEST, message),
        };
    }
    if opaque_origin {
        return StatusCode::FORBIDDEN.into_response();
    }
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(workspace) => workspace,
        Err(response) => return response,
    };
    match state
        .runtime
        .services()
        .canvas()
        .artifact_bytes(&session_id, &workspace, &tab_id)
        .await
    {
        Ok(Some((_tab, mime, bytes))) => artifact_document_response(mime, bytes),
        Ok(None) => json_not_found("Canvas tab", &tab_id),
        Err(error) => json_error_message(error),
    }
}

/// One file inside a captured cell directory, guarded the way every artifact
/// read is guarded: the manifest is data, not a trust anchor, so traversal and
/// symlink escapes are refused here rather than trusted upstream.
fn read_cell_artifact_file(
    dir: &std::path::Path,
    relative: &str,
) -> Result<Option<(&'static str, Vec<u8>)>, String> {
    use runtime::benchmarks::artifacts;
    let candidate = dir.join(relative);
    let canonical_dir = dir
        .canonicalize()
        .map_err(|error| format!("artifact directory unavailable: {error}"))?;
    let Ok(canonical) = candidate.canonicalize() else {
        return Ok(None);
    };
    if !canonical.starts_with(&canonical_dir) {
        return Err(format!(
            "artifact path '{relative}' escapes its cell directory"
        ));
    }
    if !canonical.is_file() {
        return Ok(None);
    }
    let Some(mime) = artifacts::mime_for(relative) else {
        return Err(format!(
            "artifact path '{relative}' has no servable content type"
        ));
    };
    let bytes = std::fs::read(&canonical)
        .map_err(|error| format!("reading artifact '{relative}': {error}"))?;
    Ok(Some((mime, bytes)))
}

fn artifact_document_response(mime: &'static str, bytes: Vec<u8>) -> Response {
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CANVAS_ARTIFACT_CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // The ticket rides the path; a referrer would hand it to whatever the
    // document links out to.
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
