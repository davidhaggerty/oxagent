//! Context-footprint baseline (loop-doc PC-11 part 1, measurement only).
//!
//! Drives the SAME report the `/context` endpoint and the meter read —
//! `AgentPool::inspect_context`, a pure assembly with no LLM call — across
//! two turns of one session and records every brief component separately
//! (not just the aggregate `Briefs` number). The stable/volatile split it
//! asserts is the cache-optimization ground truth the optimization card
//! builds on: system prompt, tool schemas/policy, and the briefs are fixed
//! for a session's content; recent history and the current user message are
//! the only per-turn movers (reasoning rides inside recent history).
//!
//! Read-only by design: this file edits no prompt-assembly code. The
//! prompt-builder work it baselines is coordination-gated by the loop doc
//! (owning agent/context loop).

#[cfg(test)]
mod tests {
    use crate::RuntimeBuilder;
    use std::sync::Arc;

    async fn baseline_runtime() -> (crate::OxAgentRuntime, Arc<memory::Store>, tempfile::TempDir) {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(workspace.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let runtime = RuntimeBuilder::from_config_and_store(config, Arc::clone(&store))
            .build()
            .await
            .unwrap();
        (runtime, store, workspace)
    }

    #[tokio::test]
    async fn context_footprint_baseline_two_turn_breakdown() {
        let (runtime, store, workspace) = baseline_runtime().await;
        // Instruction-tier fixtures (PC-11 part 3): the root file is the
        // eager tier; the nested per-directory file must be INDEXED — its
        // provenance rides the brief, its body does not.
        std::fs::write(
            workspace.path().join("AGENTS.md"),
            "Workspace rules: keep changes focused and run the tests.\n",
        )
        .unwrap();
        std::fs::create_dir_all(workspace.path().join("src")).unwrap();
        std::fs::write(
            workspace.path().join("src").join("AGENTS.md"),
            "src conventions: module-private helpers stay in mod.rs.\nThe full nested tier line two.\n",
        )
        .unwrap();
        // Skill-catalog fixture (PC-11 part 5): a skill whose description is
        // far longer than the brief's 250-char per-skill bound — the catalog
        // line must carry the curated one-liner, never the full prose.
        let long_description = "x".repeat(1_000);
        println!(
            "baseline skill fixture description: {} chars",
            long_description.len()
        );
        skills::SkillCatalog::create(
            workspace.path(),
            &skills::SkillDraft {
                name: "baseline-skill".to_string(),
                description: long_description.clone(),
                short_description: Some("Baseline skill one-liner.".to_string()),
                when_to_use: None,
                license: None,
                compatibility: None,
                triggers: Vec::new(),
                advertise: true,
                disable_model_invocation: false,
                metadata: std::collections::BTreeMap::new(),
                instructions: "baseline skill instructions\n".to_string(),
            },
        )
        .unwrap();
        let session_id = "baseline-session".to_string();
        runtime
            .sessions()
            .create(&session_id, Some("baseline".to_string()), "chat")
            .await
            .unwrap();

        // Turn 1 exchange: a user ask and an assistant answer with tool work.
        store
            .append_message(
                &session_id,
                shared::types::Message::user(
                    "Summarize the auth module and fix the stale redirect.",
                ),
            )
            .await;
        store
            .append_message(
                &session_id,
                shared::types::Message::assistant(
                    "The auth module guards /admin. I fixed the redirect in auth.rs and reran the tests.",
                ),
            )
            .await;

        let generation = runtime.generation();
        let (_, turn1) = generation
            .agents
            .inspect_context(&session_id, "Now check the admin redirect.", None)
            .await
            .unwrap();

        // Turn 2: one more exchange, then re-measure. Everything that is
        // genuinely fixed for the session must not move.
        store
            .append_message(
                &session_id,
                shared::types::Message::user("Now check the admin redirect."),
            )
            .await;
        store
            .append_message(
                &session_id,
                shared::types::Message::assistant(
                    "The admin redirect is fixed and covered by the redirect test.",
                ),
            )
            .await;
        let (_, turn2) = generation
            .agents
            .inspect_context(&session_id, "And the login redirect?", None)
            .await
            .unwrap();

        // Skill-catalog breakdown (PC-11 part 5): the fixture skill's
        // description is 1,000 chars, but the brief's catalog line carries
        // only the curated one-liner — bounded at the agent level
        // (skill_catalog_line_is_bounded_to_the_distilled_summary), and
        // visible here in the section size.
        let mut rows: Vec<String> = Vec::new();
        macro_rules! record {
            ($name:ident) => {
                rows.push(format!(
                    "{}: chars {} -> {} | tokens {} -> {}",
                    stringify!($name),
                    turn1.$name.serialized_chars,
                    turn2.$name.serialized_chars,
                    turn1.$name.estimated_tokens,
                    turn2.$name.estimated_tokens,
                ));
            };
        }
        record!(system_prompt);
        record!(session_brief);
        record!(workspace_brief);
        record!(history_summary);
        record!(recent_history);
        record!(current_user);
        record!(tool_schemas);
        record!(tool_policy);

        rows.push(format!(
            "totals: chars {} -> {} | tokens {} -> {} | window {} | budget {}",
            turn1.total_serialized_chars,
            turn2.total_serialized_chars,
            turn1.total_estimated_tokens,
            turn2.total_estimated_tokens,
            turn2.context_window_tokens,
            turn2.budget_tokens,
        ));
        for row in &rows {
            println!("baseline {row}");
        }

        // PC-11 part 3, demand-driven nested instructions: the brief INDEXES
        // the nested file (provenance + first-line hint) and never carries
        // its body eagerly — the runner's on-demand injector delivers the
        // body on first work in the subtree.
        assert!(
            turn1.workspace_brief.serialized_chars > 0,
            "instruction fixtures must make this a workspace turn"
        );
        let preview = agent::preview_workspace_context(
            workspace.path(),
            None,
            // No persona: baselines measure structural brief pickup, and
            // scored cells strip persona state anyway.
            None,
            agent::InstructionLimits::default(),
            true,
            true,
        )
        .await
        .expect("the fixture workspace carries brief-worthy content");
        let rendered = preview.rendered.expect("rendered stable brief");
        assert!(
            rendered.contains("Instructions from AGENTS.md:"),
            "the eager root tier still injects full content: {rendered}"
        );
        assert!(
            rendered.contains("- src/AGENTS.md — src conventions"),
            "the nested tier must be indexed with provenance and its \
             first-line hint: {rendered}"
        );
        assert!(
            !rendered.contains("The full nested tier line two."),
            "nested content beyond the index hint must not ride the brief: {rendered}"
        );
        assert!(
            preview
                .instructions
                .iter()
                .any(|entry| entry.contains("src/AGENTS.md (on demand)")),
            "the preview must report the nested file as on-demand: {:?}",
            preview.instructions
        );
        // Repo-map slice (PC-11 part 4): the fixture's two source files
        // with a task naming one of them — the task-matching file must lead
        // the map, and the map stays inside its char budget.
        std::fs::write(
            workspace.path().join("src").join("baseline_main.rs"),
            "pub fn run_baseline_flow() {}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.path().join("src").join("baseline_other.rs"),
            "pub fn unrelated_baseline_symbol() {}\n",
        )
        .unwrap();
        let tasked = agent::repo_map::repo_map_preview(
            workspace.path(),
            "run_baseline_flow in baseline_main.rs",
        );
        let tasked = tasked.expect("fixture sources yield a map");
        let main_pos = tasked.find("baseline_main.rs").unwrap_or(usize::MAX);
        let other_pos = tasked.find("baseline_other.rs").unwrap_or(usize::MAX);
        assert!(
            main_pos < other_pos,
            "the task-matching file must lead the map: {tasked}"
        );
        assert!(
            tasked.len() <= agent::repo_map::MAX_REPO_MAP_CHARS,
            "the map keeps its char budget: {tasked}"
        );
        let global_size = agent::repo_map::repo_map_preview(workspace.path(), "")
            .map(|map| map.len())
            .unwrap_or(0);
        println!(
            "baseline repo_map: global {} chars, tasked {} chars",
            global_size,
            tasked.len()
        );

        // Fixed for the session: identity, schemas, policy.
        assert_eq!(
            turn1.system_prompt.serialized_chars, turn2.system_prompt.serialized_chars,
            "system prompt is stable across turns"
        );
        // Tier A (PC-11 part 2): the wire schema carries the one-line
        // summary per tool, not the full prose contract — the pre-slim
        // section was 17,861 chars; the slim bound keeps a wide margin for
        // surface growth while catching any regression to full prose.
        assert!(
            turn1.tool_schemas.serialized_chars < 10_000,
            "tool-schemas wire section must stay in one-line-summary \
             territory, got {} chars",
            turn1.tool_schemas.serialized_chars
        );
        assert_eq!(
            turn1.tool_schemas.serialized_chars, turn2.tool_schemas.serialized_chars,
            "tool schemas are stable across turns"
        );
        assert_eq!(
            turn1.tool_policy.serialized_chars, turn2.tool_policy.serialized_chars,
            "tool policy is stable across turns"
        );
        // Per-turn movers: the current user message changes with the ask.
        assert_ne!(
            turn1.current_user.serialized_chars, turn2.current_user.serialized_chars,
            "the current user message is the volatile baseline"
        );
    }
}
