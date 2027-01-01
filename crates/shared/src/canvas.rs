//! Canvas tabs — the durable rows behind the desktop's Canvas panel and the
//! agent's `canvas` tool (durable surfaces: generated documents, workspace
//! files, and loopback browser views).
//!
//! The row is the shared contract between every write surface (the agent
//! tool, the gateway's operator routes) and every read surface (the snapshot
//! route, the raw-bytes route, the desktop panel), so it lives here with its
//! normalization and the artifact-path convention both sides must agree on.

use crate::error::Result;
use crate::types::Timestamp;
use crate::Error;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One open (or recently closed) Canvas panel tab. Durability is the point —
/// tabs survive restarts and late-joining clients re-list them from the
/// snapshot route, never from the transcript.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanvasTab {
    pub id: String,
    pub session_id: String,
    /// `browser` | `html` | `markdown` | `image` | `pdf` | `file`.
    pub kind: String,
    pub title: String,
    /// Browser tabs only. Absent for artifact tabs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Artifact tabs only: workspace-relative path under
    /// [`CANVAS_DIR_NAME`]`/<session>/` where the displayed bytes live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_path: Option<String>,
    /// `agent` | `operator` — who opened the tab.
    pub source: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The workspace-relative directory canvas artifacts live under (the
/// tool-result spool pattern, `.oxagent/canvas/<session>/`).
pub const CANVAS_DIR_NAME: &str = ".oxagent/canvas";

/// A tab kind that renders a live URL in the panel's browser frame.
pub const CANVAS_KIND_BROWSER: &str = "browser";
/// Agent-generated self-contained HTML, rendered in a sandboxed iframe.
pub const CANVAS_KIND_HTML: &str = "html";
/// A workspace markdown file, rendered with the markdown pipeline.
pub const CANVAS_KIND_MARKDOWN: &str = "markdown";
/// A raster image or SVG diagram, rendered as an `<img>` from artifact bytes.
pub const CANVAS_KIND_IMAGE: &str = "image";
/// A PDF document. In-app embed is phase-gated; the panel offers external
/// open until that spike lands.
pub const CANVAS_KIND_PDF: &str = "pdf";
/// A workspace file with no in-app renderer (office documents, …). The panel
/// shows metadata + an external-open affordance — honest scope for v1.
pub const CANVAS_KIND_FILE: &str = "file";

/// Who opened a tab: the agent (via the `canvas` tool) or the operator (via
/// the gateway's POST route / the desktop panel).
pub const CANVAS_SOURCE_AGENT: &str = "agent";
pub const CANVAS_SOURCE_OPERATOR: &str = "operator";

/// Hard cap on a copied artifact's size (`show_file`). Markdown/images/PDFs
/// fit comfortably; the cap only exists so a stray huge file can't be copied
/// into the canvas dir wholesale.
pub const CANVAS_MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;

/// The operator/agent-supplied fields of a canvas push, before the store
/// stamps id + timestamps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasTabInput {
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_path: Option<String>,
    pub source: String,
}

impl CanvasTabInput {
    /// Edge-trim the title and enforce the kind/source vocabulary. One
    /// normalization point so every write surface stores the same shape.
    pub fn normalized(self) -> Result<Self> {
        let title = self.title.trim().to_string();
        if title.is_empty() {
            return Err(Error::Config("canvas tab title must not be empty".into()));
        }
        if title.chars().count() > CANVAS_MAX_TITLE_CHARS {
            return Err(Error::Config(format!(
                "canvas tab title exceeds {CANVAS_MAX_TITLE_CHARS} chars"
            )));
        }
        if !matches!(
            self.kind.as_str(),
            CANVAS_KIND_BROWSER
                | CANVAS_KIND_HTML
                | CANVAS_KIND_MARKDOWN
                | CANVAS_KIND_IMAGE
                | CANVAS_KIND_PDF
                | CANVAS_KIND_FILE
        ) {
            return Err(Error::Config(format!(
                "unknown canvas tab kind '{}' (expected browser, html, markdown, image, pdf, or file)",
                self.kind
            )));
        }
        if self.source != CANVAS_SOURCE_AGENT && self.source != CANVAS_SOURCE_OPERATOR {
            return Err(Error::Config(
                "canvas tab source must be 'agent' or 'operator'".into(),
            ));
        }
        Ok(Self {
            kind: self.kind,
            title,
            url: self.url,
            content_path: self.content_path,
            source: self.source,
        })
    }
}

/// Title cap for a tab label — a strip label, not a document.
pub const CANVAS_MAX_TITLE_CHARS: usize = 200;

/// `<workspace>/`[`CANVAS_DIR_NAME`]`/<session_id>` — where `show_html`
/// bodies and copied `show_file` artifacts land. Shared by the tool (writes)
/// and the gateway/service (reads + cleanup) so the layout can't drift.
pub fn canvas_artifact_dir(workspace: &Path, session_id: &str) -> PathBuf {
    workspace.join(CANVAS_DIR_NAME).join(session_id)
}

/// The workspace-relative `content_path` recorded on an artifact tab — the
/// exact string every read surface resolves back through
/// [`resolve_canvas_artifact`]. One formatter so the stored shape can't
/// drift from the resolver.
pub fn canvas_content_path(session_id: &str, file_name: &str) -> String {
    format!("{CANVAS_DIR_NAME}/{session_id}/{file_name}")
}

/// Resolve a tab row's `content_path` (workspace-relative) against a
/// workspace root, rejecting traversal out of the workspace. Returns `None`
/// for tabs without an artifact (browser tabs), paths that escape, and
/// missing files.
pub fn resolve_canvas_artifact(workspace: &Path, content_path: &str) -> Option<PathBuf> {
    let relative = content_path.trim_start_matches('/');
    if relative.is_empty() {
        return None;
    }
    // An absolute `content_path` replaces the workspace under `Path::join` —
    // `strip_prefix` catches that. `.`/`..` components are rejected outright
    // (lexical normalization can't be trusted on untrusted input).
    let joined = workspace.join(relative);
    let stripped = joined.strip_prefix(workspace).ok()?;
    if stripped.as_os_str().is_empty() {
        return None;
    }
    for component in stripped.components() {
        if matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::CurDir
        ) {
            return None;
        }
    }
    if !joined.is_file() {
        return None;
    }
    // Symlink containment: the file exists here, so canonicalize and confirm
    // the *target* is still inside the workspace (a symlinked artifact
    // pointing at /etc/passwd must not resolve).
    let canonical = joined.canonicalize().ok()?;
    let workspace_canonical = workspace.canonicalize().ok()?;
    canonical
        .strip_prefix(&workspace_canonical)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
        .map(|_| joined)
}

/// The side-channel payload a `canvas` tool result carries in
/// `ToolResult.data["canvas_updated"]` — the runner intercepts it and emits
/// [`crate::activity::AgentActivity::CanvasUpdated`] so live clients
/// auto-open the panel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanvasUpdateEvent {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// The browser-tab URL policy, enforced at every canvas write surface so the
/// agent path and the operator path can never launder each other. Scheme must
/// be `http`/`https`; the host must be loopback (`localhost`, `127.0.0.1`,
/// `::1`) or an exact entry of `allowed_hosts` (case-folded). Parsing goes
/// through the WHATWG-`url` crate so userinfo tricks (`http://evil.com\@…`)
/// can't smuggle a host past the check. Returns the normalized URL string.
pub fn validate_canvas_url(raw: &str, allowed_hosts: &[String]) -> Result<String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| Error::Config(format!("canvas URL '{trimmed}' is not a valid URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Config(format!(
            "canvas browser tabs support http/https URLs only (got '{}')",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| Error::Config("canvas URL has no host".into()))?
        .to_ascii_lowercase();
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1")
        || parsed.host() == Some(url::Host::Ipv6(std::net::Ipv6Addr::LOCALHOST));
    let allowed = allowed_hosts
        .iter()
        .any(|candidate| candidate.trim().to_ascii_lowercase() == host);
    if !loopback && !allowed {
        return Err(Error::Config(format!(
            "canvas browser tabs are loopback-only by default (localhost, 127.0.0.1, ::1); \
             host '{host}' needs an entry in [canvas] allowed_hosts"
        )));
    }
    Ok(parsed.to_string())
}

/// The default tab label for a browser URL: `host[:port]` plus the path when
/// it is not the root, so two tabs on one dev server (`127.0.0.1:4173/oxagent`,
/// `127.0.0.1:4173/preview.html`) read apart in the strip. Capped at
/// [`CANVAS_MAX_TITLE_CHARS`].
pub fn default_browser_title(parsed: &url::Url) -> String {
    let host = match parsed.port() {
        Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or("browser")),
        None => parsed.host_str().unwrap_or("browser").to_string(),
    };
    let path = parsed.path().trim_end_matches('/');
    let title = if path.is_empty() {
        host
    } else {
        format!("{host}{path}")
    };
    title.chars().take(CANVAS_MAX_TITLE_CHARS).collect()
}

/// Classify a file's canvas kind by extension. Unknown extensions stay
/// visible as a `file` tab (metadata + external open) rather than erroring —
/// the office-document row: honest scope, no in-app render.
pub fn kind_for_extension(path: &Path) -> &'static str {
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

/// The artifact file name a tab's copied bytes land under: the tab id (uuid)
/// plus the source file's extension.
pub fn artifact_file_name(tab_id: &str, source: &Path) -> String {
    let extension = source
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    format!("{tab_id}{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_normalization_trims_title_and_rejects_unknowns() {
        let ok = CanvasTabInput {
            kind: CANVAS_KIND_MARKDOWN.into(),
            title: "  Report  ".into(),
            url: None,
            content_path: Some(".oxagent/canvas/s/a.md".into()),
            source: CANVAS_SOURCE_AGENT.into(),
        }
        .normalized()
        .unwrap();
        assert_eq!(ok.title, "Report");

        assert!(CanvasTabInput {
            kind: CANVAS_KIND_IMAGE.into(),
            title: "   ".into(),
            url: None,
            content_path: None,
            source: CANVAS_SOURCE_AGENT.into(),
        }
        .normalized()
        .is_err());

        assert!(CanvasTabInput {
            kind: "hologram".into(),
            title: "t".into(),
            url: None,
            content_path: None,
            source: CANVAS_SOURCE_AGENT.into(),
        }
        .normalized()
        .is_err());

        assert!(CanvasTabInput {
            kind: CANVAS_KIND_PDF.into(),
            title: "t".into(),
            url: None,
            content_path: None,
            source: "model".into(),
        }
        .normalized()
        .is_err());
    }

    #[test]
    fn url_policy_admits_loopback_and_rejects_everything_else_by_default() {
        for ok in [
            "http://localhost:5173",
            "https://127.0.0.1:8080/app",
            "http://[::1]:3000",
            "http://LOCALHOST:9000",
        ] {
            assert!(
                validate_canvas_url(ok, &[]).is_ok(),
                "{ok} must pass the loopback default"
            );
        }
        for bad in [
            "http://example.com",
            "http://192.168.1.10:8080",
            "ftp://localhost",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "not a url",
            "",
        ] {
            assert!(
                validate_canvas_url(bad, &[]).is_err(),
                "{bad} must be rejected"
            );
        }
        // Userinfo tricks must not smuggle a non-loopback host past the check.
        assert!(
            validate_canvas_url("http://evil.com@localhost/", &[]).is_ok(),
            "the HOST is localhost here (userinfo before the @) — allowed"
        );
        assert!(
            validate_canvas_url("http://localhost@evil.com/", &[]).is_err(),
            "host evil.com hidden behind a localhost userinfo must be rejected"
        );
    }

    #[test]
    fn url_policy_allowlist_widens_by_exact_host() {
        let hosts = vec![
            "staging.internal".to_string(),
            "  192.168.1.50  ".to_string(),
        ];
        assert!(validate_canvas_url("http://staging.internal:8080", &hosts).is_ok());
        assert!(validate_canvas_url("http://192.168.1.50/", &hosts).is_ok());
        assert!(
            validate_canvas_url("http://staging.internal.evil.com", &hosts).is_err(),
            "suffix matches must not pass — exact hosts only"
        );
        // The allowlist widens; it does not relax the scheme rule.
        assert!(validate_canvas_url("ftp://staging.internal", &hosts).is_err());
    }

    #[test]
    fn artifact_resolution_stays_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        std::fs::create_dir_all(workspace.join(".oxagent/canvas/s1")).unwrap();
        std::fs::write(workspace.join(".oxagent/canvas/s1/a.md"), "# hi").unwrap();

        let resolved =
            resolve_canvas_artifact(workspace, ".oxagent/canvas/s1/a.md").expect("in-workspace");
        assert!(resolved.is_file());

        assert!(
            resolve_canvas_artifact(workspace, "../../../etc/passwd").is_none(),
            "traversal must be rejected"
        );
        assert!(
            resolve_canvas_artifact(workspace, "/etc/passwd").is_none(),
            "absolute out-of-workspace paths must be rejected"
        );
        assert!(resolve_canvas_artifact(workspace, "").is_none());
        // Symlink containment: a link inside the canvas dir pointing outside
        // must not resolve.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", workspace.join(".oxagent/canvas/s1/escape"))
                .unwrap();
            assert!(
                resolve_canvas_artifact(workspace, ".oxagent/canvas/s1/escape").is_none(),
                "symlink escapes must be rejected"
            );
        }
    }

    #[test]
    fn default_browser_title_names_the_path_beside_host_port() {
        let title = |raw: &str| default_browser_title(&url::Url::parse(raw).unwrap());
        assert_eq!(title("http://127.0.0.1:4173"), "127.0.0.1:4173");
        assert_eq!(title("http://127.0.0.1:4173/"), "127.0.0.1:4173");
        assert_eq!(
            title("http://127.0.0.1:4173/oxagent"),
            "127.0.0.1:4173/oxagent"
        );
        assert_eq!(title("https://localhost:8080/app/"), "localhost:8080/app");
        assert_eq!(title("http://[::1]:3000/x"), "[::1]:3000/x");
        // A long path cannot blow the tab-title cap.
        let long = format!("http://localhost:9/{}", "a".repeat(500));
        assert_eq!(title(&long).chars().count(), CANVAS_MAX_TITLE_CHARS);
    }

    #[test]
    fn kind_classification_by_extension() {
        assert_eq!(kind_for_extension(Path::new("a.MD")), CANVAS_KIND_MARKDOWN);
        assert_eq!(kind_for_extension(Path::new("b.svg")), CANVAS_KIND_IMAGE);
        assert_eq!(kind_for_extension(Path::new("c.pdf")), CANVAS_KIND_PDF);
        assert_eq!(kind_for_extension(Path::new("d.html")), CANVAS_KIND_HTML);
        assert_eq!(kind_for_extension(Path::new("e.docx")), CANVAS_KIND_FILE);
        assert_eq!(kind_for_extension(Path::new("noext")), CANVAS_KIND_FILE);
    }
}
