//! Model-driven file-summarization tool ( — the `summarize`
//! extension).
//!
//! `summarize_paths` distills a set of files/directories into a focused
//! summary using the session's provider, instead of the agent reading every
//! file into the transcript — the biggest single source of context bloat in
//! long-horizon runs ("more efficient than a subagent when you know what to
//! analyze"). Pure read of the workspace; the one-shot LLM
//! call runs under a timeout and falls back to raw excerpts on any provider
//! failure, so the tool can never break a run.

use async_trait::async_trait;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// Caps: files over
/// 100 KB are skipped; the summarizer input is capped at 200 K chars (~50 K
/// tokens) and 32 files, so a broad `paths` expansion cannot blow the prompt.
const MAX_FILE_CHARS: usize = 100_000;
const MAX_TOTAL_CHARS: usize = 200_000;
const MAX_FILES: usize = 32;
/// One-shot summarizer timeout; the tool falls back to raw excerpts on any
/// provider error or timeout.
const SUMMARIZE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Excerpt length in the no-provider fallback.
const FALLBACK_EXCERPT_CHARS: usize = 600;

/// `summarize_paths` — read-only. Summarizes files/directories (workspace-
/// relative) with a focused one-shot provider call.
pub struct SummarizePathsTool {
    config: Arc<config::Config>,
    /// Test injection: a fixed provider instead of resolving the default
    /// agent profile from config.
    provider: Option<Arc<dyn llm_providers::LLMProvider>>,
}

impl std::fmt::Debug for SummarizePathsTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SummarizePathsTool")
            .field("config", &self.config)
            .field("provider", &self.provider.as_ref().map(|_| "<provider>"))
            .finish_non_exhaustive()
    }
}

impl SummarizePathsTool {
    /// Production constructor: the provider is resolved lazily from the
    /// default agent profile on first execute.
    pub fn new(config: Arc<config::Config>) -> Self {
        Self {
            config,
            provider: None,
        }
    }

    #[cfg(test)]
    fn with_provider(
        config: Arc<config::Config>,
        provider: Arc<dyn llm_providers::LLMProvider>,
    ) -> Self {
        Self {
            config,
            provider: Some(provider),
        }
    }

    /// Resolve the default agent profile's provider (same path the pool's
    /// `build_managed` uses: connection resolution + `create_named_provider`,
    /// with the secret reference resolved lazily on first request).
    async fn resolve_provider(&self) -> Result<Arc<dyn llm_providers::LLMProvider>> {
        use llm_providers::ProviderType;
        let name = self
            .config
            .multi_agent
            .default_agent
            .clone()
            .ok_or_else(|| {
                Error::Tool("no default agent configured for summarize_paths".to_string())
            })?;
        let agent_config = self
            .config
            .multi_agent
            .agents
            .get(&name)
            .ok_or_else(|| Error::Tool(format!("default agent '{name}' not found")))?;
        let resolved = agent_config.resolve_provider(&self.config.multi_agent.connections)?;
        let provider_type = resolved
            .provider_type
            .unwrap_or_else(|| ProviderType::from_url(&resolved.base_url));
        // Same prompt-cache policy the pool's `build_managed` applies — the
        // one-shot summarize provider follows `[agent.loop]` too.
        llm_providers::create_named_provider(
            &agent_config.name,
            provider_type,
            &resolved,
            resolved.api_key_ref.as_deref(),
            self.config.agent.loop_config.cache_control_breakpoints,
        )
        .await
    }
}

#[async_trait]
impl Tool for SummarizePathsTool {
    fn name(&self) -> &str {
        "summarize_paths"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Summarize workspace files or directories with a focused one-shot provider call, instead of reading them all into context. Use when you need the gist of several files (or a whole directory) — e.g. 'what does the auth module do?' — without burning your context window. `paths` are workspace-relative; directories expand recursively (hidden dirs, node_modules, target, and files over 100 KB are skipped). Optionally focus with `question` and filter by `extensions`.",
            json!({
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}, "minItems": 1},
                    "question": {"type": "string"},
                    "extensions": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["paths"],
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let paths: Vec<String> = params
            .get("paths")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if paths.is_empty() {
            return Err(Error::Tool(
                "summarize_paths requires at least one `paths` entry".to_string(),
            ));
        }
        let question = params
            .get("question")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let extensions: Vec<String> = params
            .get("extensions")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let mut entries: Vec<(PathBuf, String)> = Vec::new();
        let mut total_chars = 0usize;
        for path in &paths {
            expand_entries(
                &ctx.workspace,
                path,
                &extensions,
                &mut entries,
                &mut total_chars,
            )?;
            if entries.len() >= MAX_FILES {
                break;
            }
        }
        if entries.is_empty() {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: "No readable files matched the given paths and filters.".to_string(),
                error: None,
                data: None,
            });
        }

        // The one-shot summarizer is best-effort: a provider *resolution*
        // failure (no default agent configured, missing secrets) or a provider
        // *call* failure (error, timeout) all funnel into the same raw-excerpt
        // fallback, so the tool can never break a run — matching the module
        // doc. Resolution is attempted inside this block (not as an early `?`)
        // precisely so a missing provider does not propagate as a tool error.
        let summary = async {
            let provider = match &self.provider {
                Some(provider) => Arc::clone(provider),
                None => self.resolve_provider().await?,
            };
            let mut body = String::new();
            for (path, content) in &entries {
                body.push_str(&format!("===== {} =====\n{content}\n\n", path.display()));
            }
            let focus = if question.is_empty() {
                String::new()
            } else {
                format!("\nFocus question: {question}\n")
            };
            let system = format!(
                "You are summarizing source files for an AI coding agent. Summarize what each \
                 file contains, how the files relate, and anything the focus question asks about.\
                 {focus}\n\
                 Be terse and factual. Keep identifiers, paths, and exact error text verbatim. \
                 If the focus question is not answerable from these files, say so explicitly.\n\
                 Reply with the summary only — no preamble."
            );
            let messages = vec![
                llm_providers::ChatMessage::text("system", system),
                llm_providers::ChatMessage::text("user", body.clone()),
            ];
            // `body.len()` is reported to the model alongside the summary.
            let _body_len = body.len();
            let response = tokio::time::timeout(SUMMARIZE_TIMEOUT, provider.chat(&messages, &[]))
                .await
                .map_err(|_| Error::Tool("summarizer timed out".to_string()))??;
            Ok::<_, Error>((response.content, _body_len))
        }
        .await;

        let output = match summary {
            Ok((text, body_len)) if !text.is_empty() => {
                format!(
                    "Summary of {} files ({} chars of input):\n\n{text}",
                    entries.len(),
                    body_len
                )
            }
            _ => {
                // Fallback: raw excerpts so the model still gets something (the
                // tool never hard-fails the run).
                tracing::warn!(
                    "summarize_paths fell back to raw excerpts (provider unavailable, errored, or timed out)"
                );
                let mut lines = vec!["Provider summarization failed; raw excerpts:".to_string()];
                for (path, content) in &entries {
                    let excerpt: String = content.chars().take(FALLBACK_EXCERPT_CHARS).collect();
                    lines.push(format!("===== {} =====\n{excerpt}", path.display()));
                }
                lines.join("\n")
            }
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: None,
        })
    }
}

/// Resolve a workspace-relative path safely: absolute paths and `..`
/// traversal out of the workspace are rejected, as are symlink escapes (the
/// canonical path must stay under the canonical workspace).
fn resolve_safe(workspace: &Path, path: &str) -> Result<PathBuf> {
    let raw = Path::new(path);
    if raw.is_absolute() {
        return Err(Error::Tool(format!(
            "path must be workspace-relative: {path}"
        )));
    }
    let candidate = workspace.join(raw);
    let canonical = candidate
        .canonicalize()
        .map_err(|_| Error::Tool(format!("path not found: {path}")))?;
    let workspace_canonical = workspace
        .canonicalize()
        .map_err(|_| Error::Tool("workspace is not accessible".to_string()))?;
    if !canonical.starts_with(&workspace_canonical) {
        return Err(Error::Tool(format!("path escapes the workspace: {path}")));
    }
    Ok(canonical)
}

/// Recursively expand `path` into `(path, content)` entries, respecting the
/// caps (file size, total chars, file count) and the extension filter.
/// Directories skip hidden entries, `node_modules`, and `target`.
fn expand_entries(
    workspace: &Path,
    path: &str,
    extensions: &[String],
    entries: &mut Vec<(PathBuf, String)>,
    total_chars: &mut usize,
) -> Result<()> {
    if entries.len() >= MAX_FILES || *total_chars >= MAX_TOTAL_CHARS {
        return Ok(());
    }
    let resolved = resolve_safe(workspace, path)?;
    let meta = std::fs::metadata(&resolved)
        .map_err(|error| Error::Tool(format!("cannot access {path}: {error}")))?;
    if meta.is_dir() {
        let mut children: Vec<PathBuf> = std::fs::read_dir(&resolved)
            .map_err(|error| Error::Tool(format!("cannot list {path}: {error}")))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            let name = child
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if child.is_dir()
                && (name.starts_with('.') || name == "node_modules" || name == "target")
            {
                continue;
            }
            // Keep the recursion workspace-relative by appending the entry
            // name to the parent's relative path (strip_prefix on the
            // workspace can fail on macOS, where /var is a symlink to
            // /private/var and read_dir yields the canonical form).
            let relative = format!("{}/{}", path.trim_end_matches('/'), name);
            expand_entries(workspace, &relative, extensions, entries, total_chars)?;
        }
    } else if extensions.is_empty()
        || extensions
            .iter()
            .any(|extension| path_has_extension(&resolved, extension))
    {
        let content = std::fs::read_to_string(&resolved)
            .map_err(|error| Error::Tool(format!("cannot read {path}: {error}")))?;
        let chars = content.chars().count();
        if chars > MAX_FILE_CHARS || *total_chars + chars > MAX_TOTAL_CHARS {
            return Ok(());
        }
        *total_chars += chars;
        entries.push((resolved, content));
    }
    Ok(())
}

fn path_has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension.trim_start_matches('.')))
}

/// Factory for the file-summarization tool. Registered by the runtime facade
/// when `[agent.loop] summarize_tool` is enabled (the default).
pub fn summarize_tools(config: Arc<config::Config>) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(SummarizePathsTool::new(config))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_providers::{ChatResponse, TokenUsage};
    use tempfile::tempdir;

    #[derive(Debug)]
    struct StubSummarizer {
        fail: bool,
        captured: std::sync::Mutex<Vec<Vec<llm_providers::ChatMessage>>>,
    }

    #[async_trait::async_trait]
    impl llm_providers::LLMProvider for StubSummarizer {
        async fn chat(
            &self,
            messages: &[llm_providers::ChatMessage],
            _tools: &[llm_providers::ToolSchema],
        ) -> Result<ChatResponse> {
            self.captured.lock().unwrap().push(messages.to_vec());
            if self.fail {
                return Err(Error::Llm("stub failure".to_string()));
            }
            Ok(ChatResponse {
                content: "SYNTHETIC SUMMARY: the auth module handles signing.".to_string(),
                reasoning_content: None,
                tool_calls: None,
                finish_reason: Some("stop".to_string()),
                usage: TokenUsage::default(),
            })
        }

        async fn chat_stream(
            &self,
            _messages: &[llm_providers::ChatMessage],
            _tools: &[llm_providers::ToolSchema],
        ) -> Result<
            std::pin::Pin<Box<dyn futures::Stream<Item = Result<llm_providers::ChatChunk>> + Send>>,
        > {
            unreachable!("summarize_paths uses chat, not stream")
        }

        fn model(&self) -> &str {
            "stub"
        }

        fn provider_name(&self) -> &str {
            "stub"
        }

        fn provider_type(&self) -> llm_providers::ProviderType {
            llm_providers::ProviderType::Local
        }

        async fn health_check(&self) -> bool {
            true
        }

        fn with_temperature(
            &self,
            _temperature: f32,
        ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
            unreachable!("stub provider never re-wraps temperature")
        }
        fn with_reasoning_effort(
            &self,
            _effort: shared::ReasoningEffort,
        ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
            unreachable!("stub provider never re-wraps temperature")
        }
    }

    fn ctx_for(workspace: &Path) -> ToolContext {
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace: workspace.to_path_buf(),
            config: Arc::new(config::Config::default()),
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

    #[test]
    fn resolve_safe_rejects_traversal_and_absolute_paths() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("ok.txt"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/inner.txt"), "y").unwrap();
        assert!(resolve_safe(dir.path(), "ok.txt").is_ok());
        assert!(resolve_safe(dir.path(), "sub/inner.txt").is_ok());
        assert!(resolve_safe(dir.path(), "../outside.txt").is_err());
        assert!(resolve_safe(dir.path(), "/etc/passwd").is_err());
        assert!(resolve_safe(dir.path(), "missing.txt").is_err());
    }

    #[test]
    fn expand_skips_hidden_oversized_and_filters_by_extension() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn a() {}").unwrap();
        std::fs::write(dir.path().join("b.md"), "# docs").unwrap();
        std::fs::create_dir_all(dir.path().join(".hidden")).unwrap();
        std::fs::write(dir.path().join(".hidden/c.rs"), "fn c() {}").unwrap();
        std::fs::write(dir.path().join("big.rs"), "x".repeat(MAX_FILE_CHARS + 10)).unwrap();

        let mut entries = Vec::new();
        let mut total = 0usize;
        expand_entries(
            dir.path(),
            ".",
            &["rs".to_string()],
            &mut entries,
            &mut total,
        )
        .unwrap();
        let names: Vec<String> = entries
            .iter()
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["a.rs"],
            "only the matching, in-cap file: {names:?}"
        );
    }

    #[tokio::test]
    async fn execute_returns_provider_summary() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("auth.rs"), "pub fn sign() {}").unwrap();
        let stub = Arc::new(StubSummarizer {
            fail: false,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let tool = SummarizePathsTool::with_provider(
            Arc::new(config::Config::default()),
            stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        );
        let result = tool
            .execute(
                ctx_for(dir.path()),
                json!({"paths": ["auth.rs"], "question": "how does signing work?"}),
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("SYNTHETIC SUMMARY"),
            "{}",
            result.output
        );
        assert!(result.output.contains("1 files"), "{}", result.output);
        // The question reached the summarizer prompt (embedded in the system
        // message; the user body carries the file contents).
        let captured = stub.captured.lock().unwrap();
        let system = &captured[0][0];
        assert!(
            system
                .content
                .text_content()
                .contains("how does signing work?"),
            "the focus question must reach the provider"
        );
        let user_body = &captured[0][1];
        assert!(
            user_body.content.text_content().contains("pub fn sign()"),
            "the file contents must reach the provider"
        );
    }

    #[tokio::test]
    async fn execute_falls_back_to_excerpts_on_provider_failure() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("auth.rs"), "pub fn sign() {}").unwrap();
        let stub = Arc::new(StubSummarizer {
            fail: true,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let tool = SummarizePathsTool::with_provider(
            Arc::new(config::Config::default()),
            stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        );
        let result = tool
            .execute(ctx_for(dir.path()), json!({"paths": ["auth.rs"]}))
            .await
            .unwrap();
        assert!(
            result.output.contains("raw excerpts"),
            "the fallback must not hard-fail the run: {}",
            result.output
        );
        assert!(result.output.contains("pub fn sign()"), "{}", result.output);
        assert!(result.error.is_none());
    }

    #[tokio::test]
    async fn execute_falls_back_to_excerpts_when_provider_cannot_be_resolved() {
        // Regression: when no provider is injected AND none can be resolved
        // from config, the tool must fall back to raw excerpts rather than
        // propagate a provider-resolution error. The module doc promises the
        // tool "can never break a run."
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("auth.rs"), "pub fn sign() {}").unwrap();
        // The default config's local profile points at localhost:1234, which
        // is reachable whenever a developer (or a drill's fake provider) runs
        // an LM Studio-style server there — resolution then SUCCEEDS and the
        // fallback never triggers. Point the default agent at port 1
        // (reserved, never listening) so resolution always fails regardless
        // of the ambient machine state.
        let mut config = config::Config::default();
        if let Some(agent) = config.multi_agent.agents.get_mut("local") {
            agent.provider.base_url = "http://127.0.0.1:1/v1".to_string();
        }
        let tool = SummarizePathsTool::new(Arc::new(config));
        let result = tool
            .execute(ctx_for(dir.path()), json!({"paths": ["auth.rs"]}))
            .await
            .expect("provider-resolution failure must not break the run");
        assert!(
            result.output.contains("raw excerpts"),
            "expected the excerpts fallback, got: {}",
            result.output
        );
        assert!(result.output.contains("pub fn sign()"), "{}", result.output);
        assert!(result.error.is_none(), "{:?}", result.error);
    }

    #[tokio::test]
    async fn execute_rejects_empty_and_missing_paths() {
        let dir = tempdir().unwrap();
        let tool = SummarizePathsTool::with_provider(
            Arc::new(config::Config::default()),
            Arc::new(StubSummarizer {
                fail: false,
                captured: std::sync::Mutex::new(Vec::new()),
            }) as Arc<dyn llm_providers::LLMProvider>,
        );
        assert!(tool.execute(ctx_for(dir.path()), json!({})).await.is_err());
        assert!(tool
            .execute(ctx_for(dir.path()), json!({"paths": ["nope.txt"]}))
            .await
            .is_err());
        // A directory whose files are all filtered out yields "no readable
        // files" rather than an error.
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/readme.md"), "# docs").unwrap();
        let result = tool
            .execute(
                ctx_for(dir.path()),
                json!({"paths": ["docs"], "extensions": ["rs"]}),
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("No readable files"),
            "{}",
            result.output
        );
    }
}
