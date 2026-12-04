//! Embedded web UI — the desktop frontend's browser build served by the
//! gateway itself, so a paired phone (QR → `http://<host>:<port>/#token=…`)
//! gets the full app with no second server, no hosting, no certificate (the
//! tailnet path is encrypted by WireGuard; the LAN path stays on the Wi-Fi).
//!
//! The embed is compile-time conditional: `web_ui_embedded` is set only when
//! `apps/oxagent-desktop-tauri/dist/index.html` existed at build time
//! (`npm run web:build` first). Without it these routes 404 — same as a
//! `[gateway] web_ui = false` config. The UI shell is intentionally
//! unauthenticated (it is a login screen, not a secret); every meaningful
//! route stays behind the token, which the page keeps in localStorage and
//! sends as a Bearer header — never in a query string.

// A cold checkout has no `dist/` yet: the embed half cfg's out and the
// imports + `content_type_for` would flag as dead code under `-D warnings`
// — the lint gate follows the compile-time cfg, so a fresh clone passes
// Development Rule 3 before its first `npm run web:build`.
#![cfg_attr(not(web_ui_embedded), allow(dead_code, unused_imports))]

use super::{json_error, TransportState};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};

#[cfg(web_ui_embedded)]
pub(in crate::http) static WEB_UI: include_dir::Dir<'static> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../apps/oxagent-desktop-tauri/dist");

fn ui_unavailable() -> Response {
    let mut response = json_error(
        StatusCode::NOT_FOUND,
        "Browser access is unavailable. Open Pair a Device on the desktop and arm pairing, or check that browser access is enabled in this build.",
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// The default follows the live arm and the durable device ledger. Existing
/// explicit overrides keep their meaning, and a failed ledger read stays closed.
async fn ui_enabled(state: &TransportState) -> bool {
    if !cfg!(web_ui_embedded) {
        return false;
    }
    match state.runtime.generation().config.gateway.web_ui {
        Some(enabled) => enabled,
        None if state.claim_codes.is_armed() => true,
        None => match state.runtime.devices().list().await {
            Ok(devices) => devices
                .iter()
                .any(|device| crate::devices::record_is_live(device, chrono::Utc::now())),
            Err(error) => {
                tracing::warn!(%error, "browser shell availability lookup failed");
                false
            }
        },
    }
}

/// `GET /` — the app shell. `no-store`: the shell must be revalidated so a
/// gateway update can't strand a browser on an index referencing asset
/// hashes the serving binary does not carry.
pub(crate) async fn index(State(state): State<TransportState>) -> Response {
    serve_file(&state, "index.html").await
}

/// `GET /assets/*path` — hashed static assets. Content-hashed names make the
/// bundle immutable: a browser that has `index-a1b2.js` can cache it forever,
/// because a rebuild mints a different name and a fresh index points there.
pub(crate) async fn asset(
    State(state): State<TransportState>,
    Path(path): Path<String>,
) -> Response {
    serve_file(&state, &format!("assets/{path}")).await
}

/// `GET /sw.js` — the web-push service worker. Service-worker scope rules
/// require the file at the origin root; it is served `no-cache` (never
/// `immutable`: browsers must notice updates within a day).
pub(crate) async fn service_worker(State(state): State<TransportState>) -> Response {
    let mut response = serve_file(&state, "sw.js").await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response
}

/// The policy the app shell is served under. The transcript renders text the
/// agent read from elsewhere (a fetched page, a skill body imported from a
/// project), and its sanitizer is a regex over `marked`'s output — a
/// defence-in-depth layer, not a proof. This header is the second layer: no
/// inline script and no inline event handler can run in the origin that holds
/// the gateway token even if one survives sanitization, and no injected
/// `<form>` can post that origin's fields anywhere else. `frame-src` mirrors
/// the desktop webview's `tauri.conf.json` policy verbatim — canvas browser
/// tabs frame arbitrary loopback dev-server URLs (`show_url`), so the phone
/// UI needs the same allowances the desktop shell already ships with. Every
/// resource directive (img, font, media, connect) stays unset, so nothing the
/// UI loads is restricted.
const WEB_UI_CSP: &str = "script-src 'self'; object-src 'none'; base-uri 'self'; \
     form-action 'self'; frame-src 'self' http://127.0.0.1:* http://localhost:* \
     http://[::1]:* about:srcdoc blob: data:";

async fn serve_file(state: &TransportState, path: &str) -> Response {
    if !ui_enabled(state).await || path.split('/').any(|segment| segment == "..") {
        return ui_unavailable();
    }
    #[cfg(web_ui_embedded)]
    {
        let Some(file) = WEB_UI.get_file(path) else {
            return json_error(StatusCode::NOT_FOUND, "Web UI asset not found");
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static(content_type_for(path)),
        );
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static(if path == "index.html" {
                "no-store"
            } else {
                "public, max-age=31536000, immutable"
            }),
        );
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            header::HeaderValue::from_static(WEB_UI_CSP),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            header::HeaderValue::from_static("nosniff"),
        );
        (StatusCode::OK, headers, file.contents()).into_response()
    }
    #[cfg(not(web_ui_embedded))]
    {
        // Unreachable: ui_enabled is false without the embed, and the guard
        // above already returned. Keeps the fn body typed under this cfg.
        ui_unavailable()
    }
}

/// Content types for the extensions a Vite build emits; everything else falls
/// back to octet-stream (browsers download rather than execute unknown types).
fn content_type_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::content_type_for;

    #[test]
    fn content_types_cover_the_vite_output_surface() {
        assert_eq!(content_type_for("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type_for("assets/index-a1b2.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type_for("assets/main.css"),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type_for("assets/logo.svg"), "image/svg+xml");
        assert_eq!(content_type_for("assets/font.woff2"), "font/woff2");
        assert_eq!(content_type_for("unknown.bin"), "application/octet-stream");
        // No extension at all.
        assert_eq!(content_type_for("LICENSE"), "application/octet-stream");
    }
}
