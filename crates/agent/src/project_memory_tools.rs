//! Project-memory tool.
//!
//! A durable, model-curated memory file at `<workspace>/.oxagent/project-memory.md`
//! that survives sessions and compaction. The model rewrites it (`update`)
//! with the decisions, constraints, and conventions worth remembering ("we
//! use `uv run` for tests", "the DB schema is v29"); the harness injects its
//! (capped) content into the workspace brief on every context build, so a
//! small model that forgets across sessions gets the curated facts back
//! automatically — the curated counterpart of `recall_sessions`, which
//! searches raw transcripts.
//!
//! The file lives under `.oxagent/` (OxAgent's gitignored state dir), so
//! memory never pollutes the user's repo, and it is capped on both write
//! (8,192 chars) and injection (2,600 chars), so a runaway model cannot
//! balloon the prompt.

use async_trait::async_trait;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::path::Path;
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// Relative path of the memory file inside the workspace.
pub const PROJECT_MEMORY_REL: &str = ".oxagent/project-memory.md";
/// Upper bound on the stored memory content (chars). Keeps the file small
/// enough to stay meaningful and cheap to inject.
pub const MAX_PROJECT_MEMORY_CHARS: usize = 8_192;
/// Upper bound on the injected (compacted) memory content in the workspace
/// brief. Public because it is the number the model and the operator need in
/// order to reason about retention: the file's save cap is larger, so
/// anything past this budget is stored but never reaches a context build.
pub const MAX_PROJECT_MEMORY_INJECTION_CHARS: usize = 2_600;
/// Heading of the machine-notes section `save_machine` manages inside the
/// user-tier instruction file. Everything else in that file is the
/// operator's; the agent only ever inserts into this section.
pub const MACHINE_NOTES_HEADING: &str = "## Machine notes (OxAgent)";
/// Upper bound on the machine-notes section (chars). A full section fails
/// the save with a consolidation hint instead of silently dropping facts.
pub const MAX_MACHINE_NOTES_CHARS: usize = 4_096;

/// What a context build actually receives from the memory file. The file's
/// save cap exceeds its injection budget, so stored content and
/// injected content are different things: every surface that reports on the
/// file (tool result, operator API, desktop editor) reports both, because a
/// surface that shows only the stored number tells whoever curates the file
/// that all of it is being read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retention {
    /// Characters in the file.
    pub stored_chars: usize,
    /// Characters a context build actually receives.
    pub injected_chars: usize,
    /// Characters past the injection budget.
    pub elided_chars: usize,
    /// Sections the budget dropped, in source order.
    pub elided_sections: Vec<String>,
    /// True when the whole file reaches every build.
    pub complete: bool,
}

impl Retention {
    /// Measure `content` against the injection budget.
    pub fn for_content(content: &str) -> Self {
        let compacted =
            shared::text::compact_structured(content, MAX_PROJECT_MEMORY_INJECTION_CHARS);
        Self {
            stored_chars: content.chars().count(),
            injected_chars: compacted.text.chars().count(),
            elided_chars: compacted.elided_chars,
            elided_sections: compacted.elided_headings,
            complete: compacted.complete,
        }
    }

    /// The retention line every memory surface appends, so the cut is never a
    /// silent one.
    pub fn summary(&self) -> String {
        if self.complete {
            return format!(
                "{} chars stored; all {} reach every context build (injection budget {}).",
                self.stored_chars, self.stored_chars, MAX_PROJECT_MEMORY_INJECTION_CHARS
            );
        }
        let sections = if self.elided_sections.is_empty() {
            String::new()
        } else {
            format!(
                " Sections past the budget: {}.",
                self.elided_sections.join(", ")
            )
        };
        format!(
            "{} chars stored; {} reach every context build (injection budget {}). {} chars \
             past the budget.{sections}",
            self.stored_chars,
            self.injected_chars,
            MAX_PROJECT_MEMORY_INJECTION_CHARS,
            self.elided_chars,
        )
    }

    /// The machine-readable view, so a client renders server truth instead of
    /// a cap constant copied into its own source.
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "stored_chars": self.stored_chars,
            "injected_chars": self.injected_chars,
            "injection_cap": MAX_PROJECT_MEMORY_INJECTION_CHARS,
            "save_cap": MAX_PROJECT_MEMORY_CHARS,
            "elided_chars": self.elided_chars,
            "elided_sections": self.elided_sections,
            "complete": self.complete,
        })
    }
}

/// `project_memory` — read or rewrite the project memory file.
#[derive(Debug)]
pub struct ProjectMemoryTool;

#[async_trait]
impl Tool for ProjectMemoryTool {
    fn name(&self) -> &str {
        "project_memory"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            // A tool description is a per-request tax on every turn, so only
            // what the model cannot learn from a call belongs here: the file's
            // role, that `update` REPLACES rather than appends, the action
            // split, and the one-time approval both writes take. Retention
            // numbers ride `Retention::summary()` on every result instead.
            "Maintain the project's durable memory at .oxagent/project-memory.md, injected into every future context build and durable across compaction and session deletion. \"update\" REPLACES the whole file with a curated Markdown list of decisions, constraints, and conventions (e.g. 'Tests: run with uv run') — replacing, not appending, is what prunes stale entries, and headings and bullets survive injection verbatim. \"read\" returns the current content with a retention line. \"save_machine\" files THIS MACHINE's toolchain facts (env quirks, install paths, simulator IDs) into the user instruction tier. Both writes require one-time operator approval.",
            json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "update", "save_machine"],
                        "description": "read returns the current memory; update rewrites it with `content`; save_machine files a machine-level toolchain fact into the user instruction tier."
                    },
                    "content": {
                        "type": "string",
                        "description": "The full new memory content (Markdown) for update; one or a few short fact lines for save_machine. Required for both write actions; ignored for read."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        )
    }

    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let action = params
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if ctx.plan_mode && action != "read" {
            return Err(Error::Tool(
                "Plan mode is active: project memory is read-only".into(),
            ));
        }
        match action {
            "read" => {
                let path = tools::checked_project_memory_path(&ctx, Path::new(PROJECT_MEMORY_REL))?;
                let content = std::fs::read_to_string(&path).unwrap_or_default();
                if content.trim().is_empty() {
                    return Ok(ToolResult {
                        tool_name: self.name().to_string(),
                        output: "No project memory yet — use action \"update\" to write one."
                            .to_string(),
                        error: None,
                        data: None,
                    });
                }
                // The stored text verbatim: curation needs the source, and the
                // retention line below says how much of it a run will see.
                let retention = Retention::for_content(&content);
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: format!("{content}\n\n---\nRetention: {}", retention.summary()),
                    error: None,
                    data: Some(retention.to_json()),
                })
            }
            "update" => {
                let content = params
                    .get("content")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|content| !content.is_empty())
                    .ok_or_else(|| {
                        Error::Tool(
                            "project_memory update requires a non-empty 'content'".to_string(),
                        )
                    })?;
                // Refuse, never amputate. A silent cut here reports success
                // for content the operator will never read back and the model
                // will never see; the same rule `save_machine` already follows
                // at its section cap.
                let stored_chars = content.chars().count();
                if stored_chars > MAX_PROJECT_MEMORY_CHARS {
                    return Err(Error::Tool(format!(
                        "project_memory update is {stored_chars} chars, over the \
                         {MAX_PROJECT_MEMORY_CHARS}-char cap — nothing was written. Trim it to \
                         {MAX_PROJECT_MEMORY_CHARS} chars and send it again. Note that only the \
                         first {MAX_PROJECT_MEMORY_INJECTION_CHARS} chars reach a context build, \
                         so a file at the write cap still hides most of itself: put the rules \
                         that must survive in the first {MAX_PROJECT_MEMORY_INJECTION_CHARS} \
                         characters."
                    )));
                }
                tools::require_operator_approval(
                    &ctx,
                    self.name(),
                    PROJECT_MEMORY_REL,
                    "updating persistent project memory",
                    Some(params.to_string()),
                )
                .await?;
                let path = tools::checked_project_memory_path(&ctx, Path::new(PROJECT_MEMORY_REL))?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        Error::Tool(format!(
                            "failed to create the project memory dir {}: {error}",
                            parent.display()
                        ))
                    })?;
                }
                std::fs::write(&path, content).map_err(|error| {
                    Error::Tool(format!(
                        "failed to write the project memory {}: {error}",
                        path.display()
                    ))
                })?;
                let retention = Retention::for_content(content);
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: format!("Project memory updated. {}", retention.summary()),
                    error: None,
                    data: Some(json!({
                        "path": PROJECT_MEMORY_REL,
                        "retention": retention.to_json(),
                        // The receipt's standing-instruction trail reads this
                        // key off any successful result; project memory is the
                        // one durable write that bypasses the patch engine.
                        "durable_instruction_paths": [PROJECT_MEMORY_REL],
                    })),
                })
            }
            "save_machine" => {
                let content = params
                    .get("content")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|content| !content.is_empty())
                    .ok_or_else(|| {
                        Error::Tool(
                            "project_memory save_machine requires a non-empty 'content'"
                                .to_string(),
                        )
                    })?;
                // Scored runs hold the user tier out of the brief; they must
                // not be able to write into it either. Same hermeticity line,
                // write side.
                if ctx.channel == "benchmark" || ctx.channel == "benchmark-task" {
                    return Err(Error::Tool(
                        "save_machine is unavailable in benchmark contexts — the user \
                         instruction tier is held out of scored runs. Record the fact as \
                         project memory instead."
                            .to_string(),
                    ));
                }
                let target = machine_notes_path(&ctx)?;
                tools::require_operator_approval(
                    &ctx,
                    self.name(),
                    &target.display().to_string(),
                    "updating persistent user instructions",
                    Some(params.to_string()),
                )
                .await?;
                let written = append_machine_note(&target, content)?;
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: format!(
                        "Machine note filed into {} under \"{}\" ({} chars in the section). \
                         It is injected into future context builds on this machine.",
                        target.display(),
                        MACHINE_NOTES_HEADING,
                        written
                    ),
                    error: None,
                    data: Some(json!({
                        "path": target.display().to_string(),
                        "section": MACHINE_NOTES_HEADING,
                        // A user-tier instruction write is the highest-reach
                        // durable change a run can make; it lands on the
                        // receipt for the same reason the patch engine's
                        // instruction writes do.
                        "durable_instruction_paths": [target.display().to_string()],
                    })),
                })
            }
            other => Err(Error::Tool(format!(
                "unknown project_memory action '{other}' (expected \"read\", \"update\", or \
                 \"save_machine\")"
            ))),
        }
    }
}

/// Where machine notes land: the runtime-resolved user-tier instruction file
/// when one exists (so the tool writes exactly the file the brief injects),
/// else `~/.agents/AGENTS.md` — creating it on first save bootstraps the
/// user tier for every later run.
fn machine_notes_path(ctx: &ToolContext) -> Result<std::path::PathBuf> {
    if let Some(path) = ctx
        .config
        .agent
        .loop_config
        .user_instructions_file
        .as_deref()
    {
        return Ok(path.to_path_buf());
    }
    let home = machine_home_dir().ok_or_else(|| {
        Error::Tool(
            "cannot resolve a home directory for the user instruction tier — \
             machine notes are unavailable on this host"
                .to_string(),
        )
    })?;
    Ok(home.join(".agents").join("AGENTS.md"))
}

#[cfg(windows)]
fn machine_home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
}

#[cfg(not(windows))]
fn machine_home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(std::path::PathBuf::from)
}

/// The managed section spans from its heading to the next `## ` heading (or
/// EOF). Returns `(insert_at, heading..end)` — new lines insert at the
/// section's end so existing notes keep their order.
fn machine_section_span(lines: &[String], start: usize) -> (usize, std::ops::Range<usize>) {
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.trim_start().starts_with("## "))
        .map(|offset| start + 1 + offset)
        .unwrap_or(lines.len());
    (end, start..end)
}

/// The builder a generated file names in its leading comment, if any. The
/// user instruction tier is frequently a rebuild product — a dotfiles
/// installer merges tracked sources into it — so a note written into such a
/// file is erased by the next rebuild, long after the write reported that it
/// was filed.
fn generated_by(content: &str) -> Option<String> {
    let first = content.lines().find(|line| !line.trim().is_empty())?.trim();
    let inner = first.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let builder = inner
        .strip_prefix("generated by ")
        .or_else(|| inner.strip_prefix("Generated by "))?;
    Some(builder.trim().to_string())
}

/// Append `entry` to the managed machine-notes section of `path`, leaving
/// every other byte of the operator's file untouched. Lines are normalized
/// to bullets, rejected when already present verbatim, and the section is
/// size-capped. Returns the section's char count after the write.
fn append_machine_note(path: &std::path::Path, entry: &str) -> Result<usize> {
    let new_lines: Vec<String> = entry
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            if line.starts_with("- ") || line.starts_with('#') {
                line.to_string()
            } else {
                format!("- {line}")
            }
        })
        .collect();
    if new_lines.is_empty() {
        return Err(Error::Tool(
            "project_memory save_machine content normalized to nothing".to_string(),
        ));
    }

    let existing = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(builder) = generated_by(&existing) {
        return Err(Error::Tool(format!(
            "the user instruction tier {} is a generated artifact — its first line names \
             \"{builder}\" as the builder, so the next rebuild erases anything written here. \
             File this fact in the tracked source that builder reads, or record it as project \
             memory. Refusing to file a note that its own success message would not keep.",
            path.display()
        )));
    }
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();

    let (insert_at, section_range) = match lines
        .iter()
        .position(|line| line.trim() == MACHINE_NOTES_HEADING)
    {
        Some(start) => machine_section_span(&lines, start),
        None => {
            if lines.last().map(|line| !line.trim().is_empty()) == Some(true) {
                lines.push(String::new());
            }
            lines.push(MACHINE_NOTES_HEADING.to_string());
            lines.push(String::new());
            let start = lines.len() - 2;
            (lines.len(), start..lines.len())
        }
    };

    for line in &new_lines {
        if lines[section_range.clone()]
            .iter()
            .any(|existing| existing.trim() == line.as_str())
        {
            return Err(Error::Tool(format!(
                "machine note already filed: '{line}'. Check the \"{}\" section of {} before \
                 saving again.",
                MACHINE_NOTES_HEADING,
                path.display()
            )));
        }
    }

    for (offset, line) in new_lines.iter().enumerate() {
        lines.insert(insert_at + offset, line.clone());
    }

    let section_chars = lines
        .iter()
        .position(|line| line.trim() == MACHINE_NOTES_HEADING)
        .map(|start| {
            let (_, range) = machine_section_span(&lines, start);
            lines[range]
                .iter()
                .map(|line| line.chars().count() + 1)
                .sum::<usize>()
        })
        .unwrap_or(0);
    if section_chars > MAX_MACHINE_NOTES_CHARS {
        return Err(Error::Tool(format!(
            "the machine-notes section is at its {}-char cap — consolidate or shorten the \
             existing notes before filing more",
            MAX_MACHINE_NOTES_CHARS
        )));
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Tool(format!(
                "failed to create the user instruction dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    let mut output = lines.join("\n");
    output.push('\n');
    std::fs::write(path, &output).map_err(|error| {
        Error::Tool(format!(
            "failed to write machine notes to {}: {error}",
            path.display()
        ))
    })?;
    Ok(section_chars)
}

/// Factory for the project-memory tool. Registered by the runtime facade
/// when `[agent.loop] project_memory` is enabled (the default).
pub fn project_memory_tools() -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(ProjectMemoryTool)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tools::ToolContext;

    #[derive(Debug)]
    struct ApproveFixture;

    #[async_trait]
    impl tools::ToolApprovalBroker for ApproveFixture {
        async fn request_command_approval(
            &self,
            mut approval: shared::types::AgentCommandApproval,
        ) -> Result<shared::types::AgentCommandApproval> {
            assert!(approval.reason.contains("one-time operator approval"));
            approval.status = shared::types::AgentCommandApprovalStatus::Approved;
            Ok(approval)
        }
    }

    fn ctx_for(workspace: &Path) -> ToolContext {
        let mut config = config::Config::default();
        config.agent.workspace = workspace.to_path_buf();
        ToolContext {
            session_id: "project-memory-test".to_string(),
            user_id: None,
            channel: "cli".to_string(),
            workspace: workspace.to_path_buf(),
            config: Arc::new(config),
            run_id: None,
            tool_call_id: Some("call-1".to_string()),
            approval_broker: Some(Arc::new(ApproveFixture)),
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

    #[tokio::test]
    async fn unattended_without_operator_approval_cannot_change_durable_memory() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = tier.path().join("AGENTS.md");
        let mut ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        ctx.approval_broker = None;
        ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
        ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
        for action in ["update", "save_machine"] {
            let error = ProjectMemoryTool
                .execute(
                    ctx.clone(),
                    json!({ "action": action, "content": "fixture note" }),
                )
                .await
                .expect_err("durable memory changes need one-time approval");
            assert!(error.to_string().contains("approval"), "{error}");
        }
        assert!(!workspace.path().join(PROJECT_MEMORY_REL).exists());
        assert!(!tier_file.exists());
    }

    #[tokio::test]
    async fn update_then_read_round_trips_the_memory_file() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let result = ProjectMemoryTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "update",
                    "content": "- Tests: run with `uv run`\n- DB schema is v29"
                }),
            )
            .await
            .unwrap();
        assert!(result.error.is_none(), "{}", result.output);
        // The receipt's standing-instruction trail reads this key off the
        // result, so a project-memory write is reviewable like a patch call.
        assert_eq!(
            result.data.as_ref().unwrap()["durable_instruction_paths"],
            json!([PROJECT_MEMORY_REL])
        );

        let read = ProjectMemoryTool
            .execute(ctx, json!({ "action": "read" }))
            .await
            .unwrap();
        assert!(read.output.contains("uv run"));
        assert!(read.output.contains("v29"));
        // The file lands under the gitignored .oxagent state dir.
        assert!(workspace
            .path()
            .join(".oxagent/project-memory.md")
            .is_file());
    }

    #[tokio::test]
    async fn update_rejects_empty_content_and_unknown_actions() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        assert!(ProjectMemoryTool
            .execute(ctx.clone(), json!({ "action": "update", "content": "   " }))
            .await
            .is_err());
        assert!(ProjectMemoryTool
            .execute(ctx.clone(), json!({ "action": "frobnicate" }))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn update_refuses_oversize_content_and_writes_nothing() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let oversized = "x".repeat(MAX_PROJECT_MEMORY_CHARS + 10_000);
        let error = ProjectMemoryTool
            .execute(ctx, json!({ "action": "update", "content": oversized }))
            .await
            .expect_err("an over-cap write must fail loudly");
        assert!(
            error
                .to_string()
                .contains(&MAX_PROJECT_MEMORY_CHARS.to_string()),
            "the refusal must name the cap: {error}"
        );
        assert!(
            !workspace.path().join(".oxagent/project-memory.md").exists(),
            "a refused write must leave no partial file"
        );
    }

    #[tokio::test]
    async fn update_accepts_content_exactly_at_the_cap() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let at_cap = "x".repeat(MAX_PROJECT_MEMORY_CHARS);
        ProjectMemoryTool
            .execute(ctx, json!({ "action": "update", "content": at_cap }))
            .await
            .unwrap();
        let stored =
            std::fs::read_to_string(workspace.path().join(".oxagent/project-memory.md")).unwrap();
        assert_eq!(stored.chars().count(), MAX_PROJECT_MEMORY_CHARS);
    }

    #[tokio::test]
    async fn update_reports_how_much_of_the_memory_reaches_a_run() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        // A document that fits the write cap but overflows the injection budget:
        // the exact shape that let stored content pass for injected content. The
        // section count grows to the budget so it cannot rot when the budget
        // moves.
        let mut content = String::from("# Rules\n\n");
        let mut index = 0;
        while content.chars().count() <= MAX_PROJECT_MEMORY_INJECTION_CHARS {
            content.push_str(&format!(
                "## Section {index}\n\n- rule {index}: a convention worth keeping\n"
            ));
            index += 1;
        }
        let stored_chars = content.chars().count();
        assert!(stored_chars <= MAX_PROJECT_MEMORY_CHARS);

        let result = ProjectMemoryTool
            .execute(ctx, json!({ "action": "update", "content": content }))
            .await
            .unwrap();
        assert!(
            result.output.contains("chars stored"),
            "the result must report storage: {}",
            result.output
        );
        assert!(
            result.output.contains("reach every context build"),
            "the result must report injection, not imply it: {}",
            result.output
        );
        assert!(
            result.output.contains("past the budget"),
            "the result must disclose the cut: {}",
            result.output
        );
        let retention = &result.data.as_ref().unwrap()["retention"];
        assert_eq!(retention["complete"], json!(false));
        assert_eq!(retention["save_cap"], json!(MAX_PROJECT_MEMORY_CHARS));
        assert_eq!(
            retention["injection_cap"],
            json!(MAX_PROJECT_MEMORY_INJECTION_CHARS)
        );
        assert!(retention["elided_chars"].as_u64().unwrap() > 0);
        assert!(retention["elided_sections"].as_array().unwrap().len() > 1);
    }

    #[tokio::test]
    async fn read_reports_full_retention_when_the_memory_fits() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        ProjectMemoryTool
            .execute(
                ctx.clone(),
                json!({ "action": "update", "content": "# Rules\n\n- use `uv run`" }),
            )
            .await
            .unwrap();
        let read = ProjectMemoryTool
            .execute(ctx, json!({ "action": "read" }))
            .await
            .unwrap();
        assert!(read.output.contains("uv run"));
        assert!(
            read.output.contains("all") && read.output.contains("reach every context build"),
            "a fitting memory is fully injected and must say so: {}",
            read.output
        );
        assert_eq!(read.data.unwrap()["complete"], json!(true));
    }

    fn ctx_with_user_tier(workspace: &Path, tier: &Path) -> ToolContext {
        let mut ctx = ctx_for(workspace);
        let mut config = config::Config::default();
        config.agent.workspace = workspace.to_path_buf();
        config.agent.loop_config.user_instructions_file = Some(tier.to_path_buf());
        ctx.config = Arc::new(config);
        ctx
    }

    #[tokio::test]
    async fn save_machine_appends_a_managed_section_preserving_the_operator_file() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = tier.path().join("AGENTS.md");
        std::fs::write(
            &tier_file,
            "# Global agent instructions\n\n## Code\n\n- Be terse.\n",
        )
        .unwrap();
        let ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        let result = ProjectMemoryTool
            .execute(
                ctx,
                json!({
                    "action": "save_machine",
                    "content": "xcodegen needs USER set or it aborts"
                }),
            )
            .await
            .unwrap();
        assert!(result.error.is_none(), "{}", result.output);
        let stored = std::fs::read_to_string(&tier_file).unwrap();
        // The operator's content survives untouched, ahead of the section.
        assert!(stored.starts_with("# Global agent instructions\n\n## Code\n\n- Be terse.\n"));
        // The fact lands bulletized under the managed heading.
        assert!(stored.contains(MACHINE_NOTES_HEADING));
        assert!(stored.contains("- xcodegen needs USER set or it aborts"));
    }

    #[tokio::test]
    async fn save_machine_rejects_a_duplicate_fact() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = tier.path().join("AGENTS.md");
        let ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        let fact = json!({ "action": "save_machine", "content": "simulator UDID is 57764" });
        ProjectMemoryTool
            .execute(ctx.clone(), fact.clone())
            .await
            .unwrap();
        let second = ProjectMemoryTool
            .execute(ctx.clone(), fact)
            .await
            .unwrap_err();
        assert!(second.to_string().contains("already filed"), "{second}");
        let stored = std::fs::read_to_string(&tier_file).unwrap();
        assert_eq!(stored.matches("- simulator UDID is 57764").count(), 1);
    }

    #[tokio::test]
    async fn save_machine_creates_the_user_tier_when_missing() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = tier.path().join(".agents").join("AGENTS.md");
        let ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        ProjectMemoryTool
            .execute(
                ctx,
                json!({ "action": "save_machine", "content": "DEVELOPER_DIR points at Xcode.app" }),
            )
            .await
            .unwrap();
        let stored = std::fs::read_to_string(&tier_file).unwrap();
        assert!(stored.contains("- DEVELOPER_DIR points at Xcode.app"));
    }

    #[tokio::test]
    async fn save_machine_is_unavailable_in_benchmark_contexts() {
        let workspace = tempfile::tempdir().unwrap();
        let mut ctx = ctx_for(workspace.path());
        ctx.channel = "benchmark-task".to_string();
        let error = ProjectMemoryTool
            .execute(
                ctx,
                json!({ "action": "save_machine", "content": "should never be written" }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("benchmark"), "{error}");
    }

    #[tokio::test]
    async fn save_machine_requires_content() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let error = ProjectMemoryTool
            .execute(ctx, json!({ "action": "save_machine" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("non-empty"), "{error}");
    }

    fn generated_tier(dir: &Path) -> std::path::PathBuf {
        let tier_file = dir.join("AGENTS.md");
        std::fs::write(
            &tier_file,
            "<!-- generated by install.sh from AGENTS.md + personal/AGENTS.md -->\n\
             # Global agent instructions\n\n\
             ## Machine notes (OxAgent)\n\n\
             - a fact the tracked source carries\n",
        )
        .unwrap();
        tier_file
    }

    #[tokio::test]
    async fn save_machine_refuses_a_generated_instruction_tier() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = generated_tier(tier.path());
        let before = std::fs::read(&tier_file).unwrap();
        let ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        let error = ProjectMemoryTool
            .execute(
                ctx,
                json!({ "action": "save_machine", "content": "cargo needs DEVELOPER_DIR set" }),
            )
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("generated artifact"), "{message}");
        // The refusal names the builder, so the note can be filed where it survives.
        assert!(message.contains("install.sh"), "{message}");
        // Nothing was written: the note must not land in a file the next rebuild erases.
        assert_eq!(std::fs::read(&tier_file).unwrap(), before);
        let stored = std::fs::read_to_string(&tier_file).unwrap();
        assert!(!stored.contains("DEVELOPER_DIR"), "{stored}");
    }

    #[tokio::test]
    async fn save_machine_files_when_a_generator_is_only_mentioned_in_prose() {
        let workspace = tempfile::tempdir().unwrap();
        let tier = tempfile::tempdir().unwrap();
        let tier_file = tier.path().join("AGENTS.md");
        // A hand-maintained tier that talks about generated files is not one.
        std::fs::write(
            &tier_file,
            "# Global agent instructions\n\n\
             ## Notes\n\n\
             - the build is generated by install.sh, but this file is mine\n",
        )
        .unwrap();
        let ctx = ctx_with_user_tier(workspace.path(), &tier_file);
        let result = ProjectMemoryTool
            .execute(
                ctx,
                json!({ "action": "save_machine", "content": "cargo needs DEVELOPER_DIR set" }),
            )
            .await
            .unwrap();
        assert!(result.error.is_none(), "{}", result.output);
        let stored = std::fs::read_to_string(&tier_file).unwrap();
        assert!(
            stored.contains("- cargo needs DEVELOPER_DIR set"),
            "{stored}"
        );
    }

    #[test]
    fn generated_by_reads_only_the_leading_generator_comment() {
        assert_eq!(
            generated_by("<!-- generated by install.sh from AGENTS.md -->\n# Global\n"),
            Some("install.sh from AGENTS.md".to_string())
        );
        // Leading blank lines do not hide the marker.
        assert_eq!(
            generated_by("\n\n<!-- Generated by build.rs -->\n"),
            Some("build.rs".to_string())
        );
        // A comment that does not name a builder, and prose that mentions one, are not markers.
        assert_eq!(generated_by("<!-- keep in sync -->\n"), None);
        assert_eq!(
            generated_by("# Global\n\n- generated by install.sh, but this is mine\n"),
            None
        );
        assert_eq!(generated_by(""), None);
    }
}
