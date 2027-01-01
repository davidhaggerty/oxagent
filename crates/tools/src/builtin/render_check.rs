//! `render_check` — render an HTML artifact in a hermetic headless browser and
//! report whether it actually works.
//!
//! A model writing a canvas/Three.js page cannot otherwise see its own output:
//! the file exists and reads fine while the page renders blank because a script
//! died on load. This tool closes that loop inside the agent's turn — a syntax
//! gate first (cheap, catches the parse errors that dominate), then a real
//! render with uncaught console errors and blankness. With `screenshot` it
//! attaches the rendered frame the same way `view_image` does, so a vision model
//! can look at what it drew.

use std::path::Path;

use super::*;

#[derive(Debug, Clone)]
pub(crate) struct RenderCheckTool;

#[derive(Debug, Deserialize)]
pub struct RenderCheckParams {
    /// Workspace-relative HTML file to render.
    pub path: String,
    /// Capture a screenshot into `.oxagent/render/` and attach it to the turn.
    #[serde(default)]
    pub screenshot: bool,
}

/// Size cap mirrors `view_image`: a full-window PNG of a real scene stays well
/// under it, and a larger one would blow up the prompt.
const MAX_SCREENSHOT_BYTES: u64 = 8 * 1024 * 1024;

#[async_trait]
impl Tool for RenderCheckTool {
    fn name(&self) -> &str {
        "render_check"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "render_check",
            include_str!("../../../../prompts/render-check-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "screenshot": {"type": "boolean"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Render an HTML file and report whether it actually renders.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: RenderCheckParams =
            serde_json::from_value(params).map_err(|e| invalid_params("render_check", &e))?;
        let path = Path::new(&params.path);
        let resolved = sandbox_read_path_in(&ctx, path, true)?;
        if !resolved.is_file() {
            return Err(Error::Tool(format!(
                "render_check: '{}' does not exist in the workspace",
                params.path
            )));
        }

        // Attaching the frame needs the same flag view_image gates on; without
        // it the check still runs and just reports text.
        let attach_image = params.screenshot && ctx.config.agent.inline_images;
        let workspace = ctx.workspace.clone();
        let relative = params.path.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            // The agent-facing tool stays fully sealed: it has no task context
            // to justify resolving a CDN, so any external fetch is the page's
            // own failure to report.
            shared::render_check::check_html(&workspace, &relative, attach_image, &[])
        })
        .await
        .map_err(|error| Error::Tool(format!("render_check task panicked: {error}")))?;

        let mut output = outcome.summary();
        if let Some(screenshot) = &outcome.screenshot {
            output.push_str(&format!("\nscreenshot: {screenshot}"));
        }
        if params.screenshot && !ctx.config.agent.inline_images {
            output.push_str(
                "\n(no image attached: agent.inline_images is off — the screenshot path above is still on disk)",
            );
        }
        if !outcome.console_errors.is_empty() {
            output.push_str("\nconsole:");
            for line in outcome.console_errors.iter().take(4) {
                output.push_str(&format!("\n  {line}"));
            }
        }
        // Warnings never changed the verdict, but they are the only evidence a
        // painting-but-broken page gives: an unknown library constant, a shader
        // that fell back, a deprecation that is noisy but harmless.
        if !outcome.warnings.is_empty() {
            output.push_str("\nconsole warnings (not counted as a failure):");
            for line in outcome.warnings.iter().take(4) {
                output.push_str(&format!("\n  {line}"));
            }
        }

        let mut data = serde_json::json!({
            "ok": outcome.rendered,
            "rendered": outcome.rendered,
            "blank": outcome.blank,
            "browser_available": outcome.browser_available,
            "inconclusive": outcome.inconclusive,
            "cached": outcome.cached,
            "console_errors": outcome.console_errors,
            "warnings": outcome.warnings,
        });
        if let Some(syntax_error) = &outcome.syntax_error {
            data["syntax_error"] = serde_json::json!(syntax_error);
        }

        // Attach the frame exactly the way view_image does: the runner turns
        // data["images"] into a multimodal user message.
        if let Some(relative_shot) = &outcome.screenshot {
            data["screenshot"] = serde_json::json!(relative_shot);
            let shot_path = ctx.workspace.join(relative_shot);
            match std::fs::metadata(&shot_path) {
                Ok(metadata) if metadata.len() <= MAX_SCREENSHOT_BYTES => {
                    if let Ok(bytes) = std::fs::read(&shot_path) {
                        let encoded = base64::prelude::BASE64_STANDARD.encode(&bytes);
                        data["images"] =
                            serde_json::json!([format!("data:image/png;base64,{encoded}")]);
                        data["detail"] = serde_json::json!("auto");
                    }
                }
                Ok(metadata) => {
                    output.push_str(&format!(
                        "\n(screenshot not attached: {} bytes exceeds the {} byte cap)",
                        metadata.len(),
                        MAX_SCREENSHOT_BYTES
                    ));
                }
                Err(_) => {}
            }
        }

        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            // A page that does not render is a finding, not a tool failure:
            // the model must read the verdict to fix it.
            error: None,
            data: Some(data),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 8x8 black/white checkerboard PNG — non-blank, so the verdict passes.
    const CHECKER_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAHElEQVR4nGPg4uL6/+HDh/+4aAZ8kiCaYViYAAALB52B9Lr6CQAAAABJRU5ErkJggg==";

    fn ctx_with_workspace(workspace: &Path) -> ToolContext {
        ToolContext {
            session_id: "test".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: workspace.to_path_buf(),
            config: std::sync::Arc::new(config::Config::default()),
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
        }
    }

    /// A scripted chrome-headless-shell: writes the fixture PNG wherever
    /// `--screenshot=` points, so the tool's plumbing is testable with no real
    /// browser on the machine. The body is Node so one body serves every
    /// platform; Windows cannot start a shell script through `CreateProcess`,
    /// so `fake_browser` wraps the same body in a `.cmd` there.
    #[cfg(not(windows))]
    fn fake_browser(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-chrome.sh");
        let body = format!(
            "#!/usr/bin/env node\n{}",
            fake_browser_body(&checker_png_path(dir))
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(windows)]
    fn fake_browser(dir: &Path) -> PathBuf {
        let body = fake_browser_body(&checker_png_path(dir));
        std::fs::write(dir.join("fake-chrome.js"), body).unwrap();
        let wrapper = dir.join("fake-chrome.cmd");
        std::fs::write(&wrapper, "@echo off\r\nnode \"%~dp0fake-chrome.js\" %*\r\n").unwrap();
        wrapper
    }

    /// The fixture PNG the fake browser copies to `--screenshot=`.
    fn checker_png_path(dir: &Path) -> PathBuf {
        let png = dir.join("scene.png");
        let bytes = base64::prelude::BASE64_STANDARD
            .decode(CHECKER_PNG)
            .expect("fixture decodes");
        std::fs::write(&png, bytes).unwrap();
        png
    }

    /// A Node body that copies the fixture PNG to `--screenshot=`.
    fn fake_browser_body(png: &Path) -> String {
        format!(
            r#"const fs = require('fs');
let out = '';
for (const arg of process.argv.slice(2)) {{
  if (arg.startsWith('--screenshot=')) {{
    out = arg.slice('--screenshot='.length);
  }}
}}
fs.copyFileSync({}, out);
"#,
            js_string(&png.to_string_lossy())
        )
    }

    /// A JS string literal for a path, with Windows backslashes escaped.
    fn js_string(value: &str) -> String {
        let mut quoted = String::from("\"");
        for character in value.chars() {
            match character {
                '\\' => quoted.push_str("\\\\"),
                '"' => quoted.push_str("\\\""),
                _ => quoted.push(character),
            }
        }
        quoted.push('"');
        quoted
    }

    #[tokio::test]
    async fn syntax_error_reports_the_failure_without_a_browser() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("page.html"),
            "<!doctype html><script>const x = (h := 1);</script>",
        )
        .unwrap();
        let result = RenderCheckTool
            .execute(
                ctx_with_workspace(dir.path()),
                serde_json::json!({ "path": "page.html" }),
            )
            .await
            .expect("a verdict is a result, not an error");
        assert!(result.output.contains("SYNTAX ERROR"), "{}", result.output);
        let data = result.data.unwrap();
        assert_eq!(data["ok"], serde_json::json!(false));
        assert!(data["syntax_error"].as_str().is_some());
    }

    #[tokio::test]
    async fn rendering_page_passes_and_screenshot_is_recorded() {
        let dir = TempDir::new().unwrap();
        let browser = fake_browser(dir.path());
        // Process-global override: the only test that exercises the browser path.
        std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &browser);
        std::fs::write(
            dir.path().join("page.html"),
            r#"<!doctype html><body style="background:#eee"><div style="width:9px;height:9px;background:#333"></div></body>"#,
        )
        .unwrap();
        let result = RenderCheckTool
            .execute(
                ctx_with_workspace(dir.path()),
                serde_json::json!({ "path": "page.html", "screenshot": true }),
            )
            .await
            .expect("render check runs");
        let data = result.data.clone().unwrap();
        assert_eq!(
            data["ok"],
            serde_json::json!(true),
            "output: {}",
            result.output
        );
        assert!(dir.path().join(".oxagent/render/page.png").exists());
        assert!(
            data["images"]
                .as_array()
                .is_some_and(|images| !images.is_empty()),
            "screenshot rides data.images: {data}"
        );
        // A freshly run, warning-free verdict: the tool reports whether it is a
        // replay or a probe, so a caller never mistakes one for the other.
        assert_eq!(data["cached"], serde_json::json!(false));
        assert_eq!(data["inconclusive"], serde_json::json!(false));
        assert_eq!(data["warnings"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn missing_file_is_a_tool_error() {
        let dir = TempDir::new().unwrap();
        let error = RenderCheckTool
            .execute(
                ctx_with_workspace(dir.path()),
                serde_json::json!({ "path": "nope.html" }),
            )
            .await
            .expect_err("a missing file is an argument error");
        assert!(error.to_string().contains("does not exist"));
    }
}
