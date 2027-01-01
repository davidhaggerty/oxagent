//! Render check for HTML benchmark artifacts — the cell-facing wrapper around
//! [`shared::render_check`], which owns the browser discovery, the hermetic
//! spawn, the `node --check` syntax gate, and the blankness verdict.
//!
//! What lives here is the part only a benchmark needs: which files to check,
//! and the follow-up message that tells the agent its page does not render.

use std::fs;
use std::path::Path;

pub use shared::render_check::RenderOutcome as RenderCheckOutcome;

/// Check one artifact without capturing its screenshot (a cell's nudge quotes
/// text; the operator reviews the artifact itself). `allow_hosts` is the task's
/// CDN allowance — empty keeps the browser's DNS seal absolute.
pub fn check_html(
    workspace: &Path,
    relative_path: &str,
    allow_hosts: &[String],
) -> RenderCheckOutcome {
    shared::render_check::check_html(workspace, relative_path, false, allow_hosts)
}

/// Resolve the files to check: the task's configured list when it names any,
/// otherwise every `*.html` file in the cell workspace (recursive, bounded —
/// generated dirs and VCS state are skipped, and a runaway tree cannot hang
/// the check).
pub fn target_files(workspace: &Path, configured: &[String]) -> Vec<String> {
    if !configured.is_empty() {
        return configured.to_vec();
    }
    let mut found = Vec::new();
    let mut stack = vec![workspace.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > 2_000 || found.len() >= 50 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if matches!(
                    name.as_ref(),
                    ".git" | "node_modules" | ".oxagent" | "target"
                ) {
                    continue;
                }
                stack.push(path);
            } else if name.ends_with(".html") {
                if let Some(label) = relative_label(workspace, &path) {
                    found.push(label);
                }
            }
        }
    }
    found.sort();
    found
}

/// A workspace-relative label with forward slashes, so a verdict names
/// `sub/b.html` on every platform.
fn relative_label(workspace: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(workspace).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The follow-up message the harness sends when a check fails — names the
/// file, the verdict, and the first errors so the agent can fix its own
/// output without a browser of its own.
pub fn nudge_message(outcomes: &[RenderCheckOutcome]) -> String {
    let mut lines = vec![
        "RENDER CHECK FAILED — your HTML artifact does not render in a browser.".to_string(),
        "The harness loaded it headlessly (offline; libraries must come from the local ./vendor directory).".to_string(),
        String::new(),
    ];
    for outcome in outcomes {
        if outcome.rendered {
            continue;
        }
        lines.push(format!("- {}:", outcome.file));
        if let Some(error) = &outcome.syntax_error {
            lines.push(format!("  syntax error: {error}"));
        }
        if outcome.blank {
            lines.push("  the page renders blank (no visible content)".to_string());
        }
        if !outcome.browser_available && outcome.syntax_error.is_none() {
            lines.push(
                "  (no render-check browser on this machine — fix the file by inspection)"
                    .to_string(),
            );
        }
        for error in outcome.console_errors.iter().take(4) {
            lines.push(format!("  console: {error}"));
        }
    }
    lines.push(String::new());
    lines.push(
        "Fix the file so it renders: check for syntax errors, unresolved imports, and runtime exceptions. \
         Re-read the file after editing. Do not claim browser testing — the harness runs the check for you."
            .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(file: &str, rendered: bool) -> RenderCheckOutcome {
        RenderCheckOutcome {
            file: file.to_string(),
            rendered,
            ..Default::default()
        }
    }

    #[test]
    fn nudge_message_names_file_and_errors() {
        let failed = RenderCheckOutcome {
            file: "pagoda.html".to_string(),
            blank: true,
            console_errors: vec!["Uncaught SyntaxError: unexpected token".to_string()],
            browser_available: true,
            ..Default::default()
        };
        let message = nudge_message(&[failed]);
        assert!(message.contains("RENDER CHECK FAILED"));
        assert!(message.contains("pagoda.html"));
        assert!(message.contains("Uncaught SyntaxError"));
        assert!(message.contains("renders blank"));
    }

    #[test]
    fn nudge_message_quotes_a_syntax_error() {
        let failed = RenderCheckOutcome {
            file: "page.html".to_string(),
            syntax_error: Some("SyntaxError: Unexpected token ':'".to_string()),
            browser_available: true,
            ..Default::default()
        };
        let message = nudge_message(&[failed]);
        assert!(message.contains("syntax error: SyntaxError: Unexpected token"));
    }

    #[test]
    fn nudge_message_skips_rendered_files() {
        assert!(!nudge_message(&[outcome("good.html", true)]).contains("good.html"));
    }

    #[test]
    fn target_files_prefers_the_configured_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.html"), "x").unwrap();
        assert_eq!(
            target_files(dir.path(), &["explicit.html".to_string()]),
            vec!["explicit.html".to_string()]
        );
    }

    #[test]
    fn target_files_walks_html_and_skips_generated_dirs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.html"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/b.html"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        std::fs::write(dir.path().join("node_modules/c.html"), "x").unwrap();
        assert_eq!(
            target_files(dir.path(), &[]),
            vec!["a.html".to_string(), "sub/b.html".to_string()]
        );
    }
}
