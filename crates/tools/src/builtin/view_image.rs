//! `view_image` — load a local image file as a vision input.
//!
//! OxAgent's `read` rejects binary, so until now the model could only see
//! images it captured with other tooling. This tool reads an image file,
//! base64-encodes it, and returns it in `ToolResult.data["images"]` — the
//! exact shape the runner already auto-attaches to the next model turn as
//! `ContentPart::ImageUrl`. Zero runner changes.
//!
//! Pure read: no approval gate, no mutation, no Store. Lives in `crates/tools`
//! alongside `read`/`web_fetch` (it needs neither keys nor persistence) and is
//! registered as a builtin via `maybe_register!`, so `tools.disabled` and the
//! short-description drift guard both apply.

use super::*;
use shared::workspace::image_mime_for_extension;
use std::ffi::OsStr;

/// Size cap on a single image: 8 MiB. Larger images blow up the prompt and
/// rarely carry proportionally more signal — the model is better served by a
/// cropped read; the ceiling keeps a bounded prompt cost, and the
/// gateway's raw-bytes route (which serves the desktop's image viewer) holds
/// the same ceiling so a file the model can see is a file the panel displays.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct ViewImageTool;

#[derive(Debug, Deserialize)]
pub struct ViewImageParams {
    /// Workspace-relative (or absolute-within-workspace) image path.
    pub path: String,
    /// Vision fidelity hint passed through to providers that honor it
    /// (OpenAI-style `detail`). `auto` lets the provider decide.
    #[serde(default)]
    pub detail: Option<String>,
}

#[async_trait]
impl Tool for ViewImageTool {
    fn name(&self) -> &str {
        "view_image"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "view_image",
            include_str!("../../../../prompts/view-image-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative path to a local image (png/jpg/gif/webp)."
                    },
                    "detail": {
                        "type": "string",
                        "enum": ["auto", "low", "high"],
                        "default": "auto",
                        "description": "Vision fidelity hint (provider-dependent)."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        )
        .with_short_description("View a local image file as a vision input.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        // Gate on the same flag the runner uses to attach image parts — emit a
        // clear actionable error instead of silently returning bytes the model
        // will never see.
        if !ctx.config.agent.inline_images {
            return Err(Error::Tool(
                "view_image requires agent.inline_images = true to attach images to the model"
                    .to_string(),
            ));
        }
        let params: ViewImageParams =
            serde_json::from_value(params).map_err(|e| invalid_params("view_image", &e))?;
        let detail = params.detail.as_deref().unwrap_or("auto");
        if !["auto", "low", "high"].contains(&detail) {
            return Err(Error::Tool(format!(
                "view_image: `detail` must be one of auto|low|high, got '{detail}'"
            )));
        }

        let path = Path::new(&params.path);
        let resolved = sandbox_read_path_in(&ctx, path, true)?;

        // Extension gate before reading any bytes.
        let ext = resolved
            .extension()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mime = image_mime_for_extension(&ext).ok_or_else(|| {
            Error::Tool(format!(
                "view_image: unsupported image type '.{ext}'. Supported: png, jpg/jpeg, gif, webp."
            ))
        })?;

        let metadata = std::fs::metadata(&resolved)
            .map_err(|e| Error::Tool(format!("view_image: cannot stat '{}': {e}", params.path)))?;
        let size = metadata.len() as usize;
        if size > MAX_IMAGE_BYTES {
            return Err(Error::Tool(format!(
                "view_image: '{}' is {} bytes; the cap is {} bytes ({} MiB). Crop or downscale first.",
                params.path,
                size,
                MAX_IMAGE_BYTES,
                MAX_IMAGE_BYTES / 1024 / 1024
            )));
        }

        let bytes = tokio::fs::read(&resolved).await.map_err(|e| {
            Error::Tool(format!("view_image: failed reading '{}': {e}", params.path))
        })?;
        if bytes.is_empty() {
            return Err(Error::Tool(format!(
                "view_image: '{}' is empty",
                params.path
            )));
        }
        let b64 = base64::prelude::BASE64_STANDARD.encode(&bytes);
        let data_uri = format!("data:{mime};base64,{b64}");

        // Text output carries a compact human-readable label; the actual image
        // rides in data["images"], so
        // the runner's existing image-attachment path picks it up unchanged.
        let display_path = path.strip_prefix(&ctx.workspace).unwrap_or(path);
        let output = format!(
            "Viewed image '{}' ({} bytes, {})",
            display_path.display(),
            size,
            mime
        );
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "images": [data_uri],
                "detail": detail,
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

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

    /// Build a context with `inline_images` explicitly set (defaults to true
    /// in `AgentConfig`, so most tests leave it alone).
    fn ctx_with_inline(workspace: &Path, inline: bool) -> ToolContext {
        let mut ctx = ctx_with_workspace(workspace);
        let mut config = config::Config::default();
        config.agent.inline_images = inline;
        ctx.config = std::sync::Arc::new(config);
        ctx
    }

    fn write_image(workspace: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = workspace.join(name);
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        path
    }

    #[tokio::test]
    async fn reads_png_and_emits_data_uri() {
        let tmp = TempDir::new().unwrap();
        write_image(tmp.path(), "shot.png", &[0x89, 0x50, 0x4E, 0x47]);
        let ctx = ctx_with_inline(tmp.path(), true);
        let out = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "shot.png" }))
            .await
            .unwrap();
        assert_eq!(out.tool_name, "view_image");
        assert!(out.output.contains("shot.png"));
        assert!(out.output.contains("image/png"));
        let data = out.data.unwrap();
        let images = data["images"].as_array().unwrap();
        assert_eq!(images.len(), 1);
        assert!(images[0]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[tokio::test]
    async fn rejects_non_image_extension() {
        let tmp = TempDir::new().unwrap();
        write_image(tmp.path(), "notes.txt", b"hello");
        let ctx = ctx_with_inline(tmp.path(), true);
        let err = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "notes.txt" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unsupported image type"));
    }

    #[tokio::test]
    async fn rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let ctx = ctx_with_workspace(tmp.path());
        let err = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "../../../etc/passwd" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(".."));
    }

    #[tokio::test]
    async fn rejects_when_inline_images_disabled() {
        let tmp = TempDir::new().unwrap();
        write_image(tmp.path(), "shot.png", &[1, 2, 3, 4]);
        let ctx = ctx_with_inline(tmp.path(), false);
        let err = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "shot.png" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("inline_images = true"));
    }

    #[tokio::test]
    async fn rejects_oversized_image() {
        let tmp = TempDir::new().unwrap();
        let oversize = vec![0u8; MAX_IMAGE_BYTES + 1];
        write_image(tmp.path(), "big.png", &oversize);
        let ctx = ctx_with_inline(tmp.path(), true);
        let err = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "big.png" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cap is"));
    }

    #[tokio::test]
    async fn rejects_empty_file() {
        let tmp = TempDir::new().unwrap();
        write_image(tmp.path(), "empty.png", b"");
        let ctx = ctx_with_inline(tmp.path(), true);
        let err = ViewImageTool
            .execute(ctx, serde_json::json!({ "path": "empty.png" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty"));
    }

    #[tokio::test]
    async fn supports_jpeg_webp_gif_extensions() {
        let tmp = TempDir::new().unwrap();
        for (name, expected_mime) in [
            ("a.jpg", "image/jpeg"),
            ("b.jpeg", "image/jpeg"),
            ("c.gif", "image/gif"),
            ("d.webp", "image/webp"),
        ] {
            write_image(tmp.path(), name, &[1, 2, 3]);
            let ctx = ctx_with_inline(tmp.path(), true);
            let out = ViewImageTool
                .execute(ctx, serde_json::json!({ "path": name }))
                .await
                .unwrap();
            assert!(out.output.contains(expected_mime), "failed for {name}");
        }
    }

    #[tokio::test]
    async fn rejects_bad_detail_value() {
        let tmp = TempDir::new().unwrap();
        write_image(tmp.path(), "shot.png", &[1, 2, 3]);
        let ctx = ctx_with_inline(tmp.path(), true);
        let err = ViewImageTool
            .execute(
                ctx,
                serde_json::json!({ "path": "shot.png", "detail": "ultra" }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("detail"));
    }
}
