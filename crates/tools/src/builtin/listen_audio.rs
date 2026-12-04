//! `listen_audio` — load a local audio file as an inline audio input.
//!
//! The audio twin of `view_image`. A model can see a screenshot it captured,
//! but a clip the run produced (a rendered synthesizer patch, a game SFX, a
//! resampled sample) cannot be heard unless the operator pastes the file into a
//! chat message — so this tool reads the file, base64-encodes it, and returns it
//! in `ToolResult.data["audio"]`, the shape the runner turns into an
//! `input_audio` part on the next model turn. Zero runner-side format work.
//!
//! Pure read: no approval gate, no mutation, no Store. Lives in `crates/tools`
//! alongside `view_image` and is registered as a builtin via `maybe_register!`,
//! so `tools.disabled` and the short-description drift guard both apply.

use super::*;
use shared::workspace::{provider_audio_format, MAX_AUDIO_ATTACHMENT_BYTES};
use std::ffi::OsStr;

#[derive(Debug, Clone)]
pub(crate) struct ListenAudioTool;

#[derive(Debug, Deserialize)]
pub struct ListenAudioParams {
    /// Workspace-relative (or absolute-within-workspace) audio path.
    pub path: String,
}

#[async_trait]
impl Tool for ListenAudioTool {
    fn name(&self) -> &str {
        "listen_audio"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "listen_audio",
            include_str!("../../../../prompts/listen-audio-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a local audio file (wav/mp3)."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Listen to a local audio file (wav/mp3).")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        // The gate the runner applies before it will put an audio part on the
        // wire. Refuse here with the flag named instead of returning bytes the
        // model never receives.
        if !ctx.config.agent.inline_audio {
            return Err(Error::Tool(
                "listen_audio requires agent.inline_audio = true to attach audio to the model"
                    .to_string(),
            ));
        }
        let params: ListenAudioParams =
            serde_json::from_value(params).map_err(|e| invalid_params("listen_audio", &e))?;

        let path = Path::new(&params.path);
        let resolved = sandbox_read_path_in(&ctx, path, true)?;

        // Extension gate before reading any bytes: the same two containers the
        // attachment path admits, so anything this tool accepts is also a file
        // the operator could attach by hand.
        let ext = resolved
            .extension()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let format = provider_audio_format(&ext).ok_or_else(|| {
            Error::Tool(format!(
                "listen_audio: unsupported audio type '.{ext}'. The inline audio part carries \
                 wav and mp3 — convert it (for example `ffmpeg -i in.{ext} out.mp3`) and listen \
                 to the result."
            ))
        })?;

        let metadata = std::fs::metadata(&resolved).map_err(|e| {
            Error::Tool(format!("listen_audio: cannot stat '{}': {e}", params.path))
        })?;
        let size = metadata.len() as usize;
        if size > MAX_AUDIO_ATTACHMENT_BYTES {
            return Err(Error::Tool(format!(
                "listen_audio: '{}' is {} bytes; the cap is {} bytes ({} MiB). Trim or compress \
                 the clip and listen again.",
                params.path,
                size,
                MAX_AUDIO_ATTACHMENT_BYTES,
                MAX_AUDIO_ATTACHMENT_BYTES / 1024 / 1024
            )));
        }

        let bytes = tokio::fs::read(&resolved).await.map_err(|e| {
            Error::Tool(format!(
                "listen_audio: failed reading '{}': {e}",
                params.path
            ))
        })?;
        if bytes.is_empty() {
            return Err(Error::Tool(format!(
                "listen_audio: '{}' is empty",
                params.path
            )));
        }
        // Bare base64, no `data:` prefix: the `input_audio` part takes raw
        // base64, unlike an image's data URI.
        let b64 = base64::prelude::BASE64_STANDARD.encode(&bytes);

        // The text output is a compact human-readable label; the clip itself
        // rides in data["audio"] so the runner's audio-attachment path picks it
        // up unchanged.
        let display_path = path.strip_prefix(&ctx.workspace).unwrap_or(path);
        let name = display_path
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("clip")
            .to_string();
        let output = format!(
            "Listened to audio '{}' ({} bytes, {})",
            display_path.display(),
            size,
            format
        );
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "audio": [{
                    "data": b64,
                    "format": format,
                    "name": name,
                }],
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

    /// Build a context with `inline_audio` explicitly set (defaults to true in
    /// `AgentConfig`, so most tests leave it alone).
    fn ctx_with_inline_audio(workspace: &Path, inline: bool) -> ToolContext {
        let mut ctx = ctx_with_workspace(workspace);
        let mut config = config::Config::default();
        config.agent.inline_audio = inline;
        ctx.config = std::sync::Arc::new(config);
        ctx
    }

    fn write_audio(workspace: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = workspace.join(name);
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        path
    }

    #[tokio::test]
    async fn reads_wav_and_emits_bare_base64() {
        let tmp = TempDir::new().unwrap();
        write_audio(tmp.path(), "sfx/hit.wav", b"RIFF....WAVEfmt ");
        let ctx = ctx_with_inline_audio(tmp.path(), true);
        let out = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "sfx/hit.wav" }))
            .await
            .unwrap();
        assert_eq!(out.tool_name, "listen_audio");
        assert!(out.output.contains("hit.wav"), "{}", out.output);
        assert!(out.output.contains("wav"), "{}", out.output);
        let data = out.data.unwrap();
        let clips = data["audio"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip["format"], "wav");
        assert_eq!(clip["name"], "hit.wav");
        let encoded = clip["data"].as_str().unwrap();
        // The `input_audio` part takes bare base64 — a data: URI prefix here
        // would be sent to the provider verbatim and rejected.
        assert!(!encoded.starts_with("data:"), "got {encoded}");
        assert_eq!(
            base64::prelude::BASE64_STANDARD
                .decode(encoded)
                .expect("payload is valid base64"),
            b"RIFF....WAVEfmt "
        );
    }

    #[tokio::test]
    async fn accepts_mp3_and_wave_extensions() {
        let tmp = TempDir::new().unwrap();
        for (name, expected_format) in [("a.mp3", "mp3"), ("b.wave", "wav"), ("c.wav", "wav")] {
            write_audio(tmp.path(), name, &[1, 2, 3]);
            let ctx = ctx_with_inline_audio(tmp.path(), true);
            let out = ListenAudioTool
                .execute(ctx, serde_json::json!({ "path": name }))
                .await
                .unwrap();
            let data = out.data.unwrap();
            assert_eq!(
                data["audio"][0]["format"], expected_format,
                "wrong container for {name}"
            );
        }
    }

    #[tokio::test]
    async fn rejects_unsupported_container_with_a_conversion_hint() {
        let tmp = TempDir::new().unwrap();
        write_audio(tmp.path(), "clip.ogg", &[1, 2, 3]);
        let ctx = ctx_with_inline_audio(tmp.path(), true);
        let err = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "clip.ogg" }))
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("unsupported audio type"), "{message}");
        assert!(message.contains("ffmpeg"), "{message}");
    }

    #[tokio::test]
    async fn rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let ctx = ctx_with_workspace(tmp.path());
        let err = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "../../../etc/passwd" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(".."));
    }

    #[tokio::test]
    async fn rejects_when_inline_audio_disabled() {
        let tmp = TempDir::new().unwrap();
        write_audio(tmp.path(), "hit.wav", &[1, 2, 3, 4]);
        let ctx = ctx_with_inline_audio(tmp.path(), false);
        let err = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "hit.wav" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("inline_audio = true"));
    }

    #[tokio::test]
    async fn rejects_oversized_clip() {
        let tmp = TempDir::new().unwrap();
        let oversize = vec![0u8; MAX_AUDIO_ATTACHMENT_BYTES + 1];
        write_audio(tmp.path(), "long.wav", &oversize);
        let ctx = ctx_with_inline_audio(tmp.path(), true);
        let err = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "long.wav" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cap is"));
    }

    #[tokio::test]
    async fn rejects_empty_file() {
        let tmp = TempDir::new().unwrap();
        write_audio(tmp.path(), "empty.wav", b"");
        let ctx = ctx_with_inline_audio(tmp.path(), true);
        let err = ListenAudioTool
            .execute(ctx, serde_json::json!({ "path": "empty.wav" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty"));
    }
}
