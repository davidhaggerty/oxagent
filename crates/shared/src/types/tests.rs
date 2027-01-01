//! `crate::types` tests (verbatim move of the former inline `mod tests`).
//! Same module path (`crate::types::tests`), so `use super::*` resolves
//! identically.

use super::*;

#[test]
fn test_session_metadata() {
    let meta = SessionMetadata::new();
    assert!(meta.created_at <= chrono::Utc::now());
    assert!(meta.updated_at <= chrono::Utc::now());
}

#[test]
fn autonomous_flag_reads_strictly_true() {
    let mut meta = SessionMetadata::new();
    assert!(!autonomous_mode(&meta));
    // Any non-bool stored shape reads as attended, never as enabled.
    meta.metadata.insert(
        AUTONOMOUS_KEY.to_string(),
        serde_json::Value::String("true".to_string()),
    );
    assert!(!autonomous_mode(&meta));
    apply_autonomous(&mut meta, true);
    assert!(autonomous_mode(&meta));
    apply_autonomous(&mut meta, false);
    assert!(!autonomous_mode(&meta));
    assert!(
        !meta.metadata.contains_key(AUTONOMOUS_KEY),
        "clearing removes the key so it doesn't linger"
    );
}

#[test]
fn roster_round_trips_deduped_and_order_preserved() {
    let mut meta = SessionMetadata::new();
    assert!(session_roster(&meta).is_none());
    apply_session_roster(
        &mut meta,
        Some(&["beta".to_string(), "primary".to_string()]),
    );
    assert_eq!(
        session_roster(&meta),
        Some(vec!["beta".to_string(), "primary".to_string()])
    );
    // Duplicates collapse to the first occurrence; empty names drop.
    meta.metadata.insert(
        ROSTER_KEY.to_string(),
        serde_json::json!(["beta", "", "beta", "primary"]),
    );
    assert_eq!(
        session_roster(&meta),
        Some(vec!["beta".to_string(), "primary".to_string()])
    );
    // All-invalid shapes read as "no roster", not an empty ladder.
    meta.metadata
        .insert(ROSTER_KEY.to_string(), serde_json::json!(["", "   "]));
    assert!(session_roster(&meta).is_none());
    meta.metadata
        .insert(ROSTER_KEY.to_string(), serde_json::json!([]));
    assert!(session_roster(&meta).is_none());
    apply_session_roster(&mut meta, None);
    assert!(!meta.metadata.contains_key(ROSTER_KEY));
}

#[test]
fn objective_lock_round_trips_and_defaults_unlocked() {
    // Default: unlocked.
    let mut meta = SessionMetadata::new();
    assert!(!objective_is_locked(&meta));
    // Locking (operator PATCHed an objective) is sticky + readable.
    set_objective_locked(&mut meta, true);
    assert!(objective_is_locked(&meta));
    // Unlocking (objective cleared) resets the flag.
    set_objective_locked(&mut meta, false);
    assert!(!objective_is_locked(&meta));
    assert!(
        !meta.metadata.contains_key(SESSION_OBJECTIVE_LOCKED_KEY),
        "unlock removes the key so it doesn't linger"
    );
}

#[test]
fn session_kind_defaults_to_chat() {
    let mut meta = SessionMetadata::new();
    assert_eq!(session_kind(&meta), SessionKind::Chat);

    // A channel that isn't a benchmark channel, with no project root, is Chat.
    meta.channel = Some("api".to_string());
    assert_eq!(session_kind(&meta), SessionKind::Chat);
}

#[test]
fn session_kind_project_when_project_root_set() {
    let mut meta = SessionMetadata::new();
    meta.channel = Some("api".to_string());
    apply_project_root(&mut meta, Some("/Users/me/repo"));
    assert_eq!(session_kind(&meta), SessionKind::Project);
}

#[test]
fn session_kind_benchmark_channels_override_project_root() {
    // A benchmark-task cell stamps a workspace via SESSION_PROJECT_ROOT_KEY,
    // but the benchmark channel must win so those cells are never mistaken
    // for user-driven Project sessions.
    let mut meta = SessionMetadata::new();
    apply_project_root(&mut meta, Some("/tmp/oxmark/benchmark-workspaces/r1/cell"));
    meta.channel = Some("benchmark-task".to_string());
    assert_eq!(session_kind(&meta), SessionKind::BenchmarkTask);

    meta.channel = Some("benchmark".to_string());
    assert_eq!(session_kind(&meta), SessionKind::Benchmark);
}

#[test]
fn session_kind_swarm_task_channel_overrides_project_root() {
    // A small-Brain (Grug) session spawned by a Big Brain's `swarm_spawn`
    // tool stamps a workspace worktree path via
    // SESSION_PROJECT_ROOT_KEY, but the swarm-task channel must win so those
    // sessions are never mistaken for user-driven Project sessions.
    let mut meta = SessionMetadata::new();
    apply_project_root(&mut meta, Some("/tmp/oxmark/worktrees/r1/wave1/child0"));
    meta.channel = Some("swarm-task".to_string());
    meta.parent_session_id = Some("big-brain-session".to_string());
    meta.wave_index = Some(1);
    assert_eq!(session_kind(&meta), SessionKind::SwarmTask);
}

#[test]
fn session_kind_ignores_empty_project_root() {
    let mut meta = SessionMetadata::new();
    apply_project_root(&mut meta, Some("   "));
    assert_eq!(session_kind(&meta), SessionKind::Chat);
}

#[test]
fn test_workspace_tool_contracts_have_names_and_schemas() {
    let contracts = workspace_tool_contracts();
    assert!(!contracts.is_empty());
    for contract in &contracts {
        assert!(!contract.name.is_empty());
        assert!(!contract.description.is_empty());
        assert!(contract.input_schema.is_object());
    }
    let names: Vec<&str> = contracts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(contracts.len(), 11);
    assert!(names.contains(&"read"));
    assert!(names.contains(&"grep"));
    assert!(names.contains(&"glob"));
    assert!(names.contains(&"workspace_patch"));
    assert!(names.contains(&"apply_patch"));
    assert!(names.contains(&"edit"));
    assert!(names.contains(&"write"));
    assert!(names.contains(&"repo_context"));
    assert!(names.contains(&"repo_symbols"));
    assert!(names.contains(&"repo_map"));
    assert!(names.contains(&"render_check"));
}

#[test]
fn test_message_role_serialization() {
    let json = serde_json::to_string(&MessageRole::User).unwrap();
    assert_eq!(json, "\"user\"");
    let json = serde_json::to_string(&MessageRole::Assistant).unwrap();
    assert_eq!(json, "\"assistant\"");
    let json = serde_json::to_string(&MessageRole::Tool).unwrap();
    assert_eq!(json, "\"tool\"");
}

#[test]
fn test_attachment_kind_serialization() {
    let json = serde_json::to_string(&AttachmentKind::Image).unwrap();
    assert_eq!(json, "\"image\"");
}

#[test]
fn test_message_roundtrip_serde() {
    let msg = Message::user("test content");
    let json = serde_json::to_string(&msg).unwrap();
    let deserialized: Message = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.content, "test content");
    assert_eq!(deserialized.role, MessageRole::User);
    // The tool constructor is the only one wiring a non-default field: the
    // tool_results payload must actually land (the other constructors are
    // plain field echoes — not worth mirrors).
    let tool_msg = Message::tool("Result", "echo");
    assert_eq!(tool_msg.role, MessageRole::Tool);
    assert!(tool_msg.tool_results.is_some());
}

#[test]
fn test_agent_command_approval_pending() {
    let approval = AgentCommandApproval::pending(
        "sess-1",
        "run-1",
        "call-1",
        "process_exec",
        "cargo test",
        "needs review",
    );
    assert_eq!(approval.session_id, "sess-1");
    assert_eq!(approval.command, "cargo test");
    assert_eq!(approval.status, AgentCommandApprovalStatus::Pending);
    assert!(approval.resolved_at.is_none());
    assert!(!approval.id.is_empty());
}

#[test]
fn test_approval_status_serde() {
    let json = serde_json::to_string(&AgentCommandApprovalStatus::Approved).unwrap();
    assert_eq!(json, "\"approved\"");
    let json = serde_json::to_string(&AgentCommandApprovalStatus::TimedOut).unwrap();
    assert_eq!(json, "\"timed_out\"");
}

#[test]
fn prefix_matches_command_respects_word_boundary() {
    // This gates auto-approval of shell commands in three places (tools,
    // agent runner, service approvals). The contract from the docstring:
    // `git` matches `git` and `git status` but must NOT match `github`.
    assert!(prefix_matches_command("git", "git"));
    assert!(prefix_matches_command("git", "git status"));
    // No false approvals: a shared prefix without a word boundary is a
    // different command and must be rejected.
    assert!(!prefix_matches_command("git", "github"));
    assert!(!prefix_matches_command("git", "gitx"));
    assert!(!prefix_matches_command("gi", "git"));
    // Leading/trailing whitespace on the prefix is tolerated.
    assert!(prefix_matches_command("  git ", "git status"));
    // A longer command than the prefix never matches.
    assert!(!prefix_matches_command("git status", "git"));
    // An empty prefix must not approve a real command. (The degenerate
    // empty/empty case does compare equal, but neither value is ever
    // present in a real approval list or command preview.)
    assert!(!prefix_matches_command("", "git"));
}

#[test]
fn prefix_matches_command_treats_trailing_asterisk_as_wildcard() {
    // The session-grant shape ("Always allow" → `npm test *`) carries a
    // trailing `*` meaning "any remaining arguments". Without wildcard
    // handling the grant could only match a command containing a literal
    // asterisk — every Always-allow click was a silent no-op.
    assert!(prefix_matches_command("npm test *", "npm test"));
    assert!(prefix_matches_command(
        "npm test *",
        "npm test --workspace x"
    ));
    assert!(prefix_matches_command(
        "node --check *",
        "node --check src/main.js"
    ));
    // Wildcard never leaks past the word boundary or matches a different
    // subcommand.
    assert!(!prefix_matches_command("npm test *", "npm tester"));
    assert!(!prefix_matches_command("npm run *", "npm test"));
    // A config prefix without the asterisk keeps the plain prefix semantics
    // (leading tokens + word boundary, no wildcard needed).
    assert!(prefix_matches_command("npm test", "npm test --workspace x"));
    assert!(!prefix_matches_command("npm test", "npm tester"));
}

#[test]
fn apply_project_root_sets_clears_and_trims_override() {
    // The project-root override scopes file tools to a session workspace.
    // Setting, clearing, and trimming must all behave as documented so the
    // writer (gateway) and clearer (service) cannot drift.
    let mut meta = SessionMetadata::new();

    // None on a fresh session.
    assert!(!meta.metadata.contains_key(SESSION_PROJECT_ROOT_KEY));

    // Some sets the key.
    apply_project_root(&mut meta, Some("/abs/ws"));
    assert_eq!(
        meta.metadata.get(SESSION_PROJECT_ROOT_KEY),
        Some(&serde_json::json!("/abs/ws"))
    );

    // Whitespace is trimmed.
    apply_project_root(&mut meta, Some("  /abs/other  "));
    assert_eq!(
        meta.metadata.get(SESSION_PROJECT_ROOT_KEY),
        Some(&serde_json::json!("/abs/other"))
    );

    // None clears it back to the default workspace.
    apply_project_root(&mut meta, None);
    assert!(!meta.metadata.contains_key(SESSION_PROJECT_ROOT_KEY));

    // Empty/whitespace-only is treated as None (clears the override).
    apply_project_root(&mut meta, Some("/x"));
    apply_project_root(&mut meta, Some("   "));
    assert!(!meta.metadata.contains_key(SESSION_PROJECT_ROOT_KEY));
}

#[test]
fn approval_policy_override_sets_clears_trims_and_reads() {
    // The per-session approval-policy override is the dogfooding dial. Its
    // set/clear/trim/read behavior must mirror apply_project_root exactly
    // so the writer (gateway create + PATCH) and the reader (the agent's
    // enforcers) cannot drift.
    let mut meta = SessionMetadata::new();

    // None on a fresh session — reader returns None, enforcer falls back.
    assert!(!meta.metadata.contains_key(APPROVAL_POLICY_KEY));
    assert_eq!(approval_policy_override(&meta), None);

    // Some sets the key; reader returns the trimmed string.
    apply_approval_policy(&mut meta, Some("unattended"));
    assert_eq!(
        meta.metadata.get(APPROVAL_POLICY_KEY),
        Some(&serde_json::json!("unattended"))
    );
    assert_eq!(approval_policy_override(&meta), Some("unattended"));

    // Whitespace is trimmed on both write and read.
    apply_approval_policy(&mut meta, Some("  workspace  "));
    assert_eq!(
        meta.metadata.get(APPROVAL_POLICY_KEY),
        Some(&serde_json::json!("workspace"))
    );
    assert_eq!(approval_policy_override(&meta), Some("workspace"));

    // None clears it back to "fall back to configured policy".
    apply_approval_policy(&mut meta, None);
    assert!(!meta.metadata.contains_key(APPROVAL_POLICY_KEY));
    assert_eq!(approval_policy_override(&meta), None);

    // Empty/whitespace-only is treated as None (clears the override).
    apply_approval_policy(&mut meta, Some("prompt"));
    apply_approval_policy(&mut meta, Some("   "));
    assert!(!meta.metadata.contains_key(APPROVAL_POLICY_KEY));
    assert_eq!(approval_policy_override(&meta), None);
}

#[test]
fn approval_policy_override_stores_the_bare_lowercase_name() {
    // The override is stored as a bare lowercase string precisely so it
    // deserializes into config::ApprovalPolicy via serde without
    // translation. The enum-side half of that contract lives in the config
    // crate's tests (shared is a leaf and cannot depend on it); this pins
    // the stored shape.
    for name in ["prompt", "workspace", "unattended"] {
        let mut meta = SessionMetadata::new();
        apply_approval_policy(&mut meta, Some(name));
        let raw = meta
            .metadata
            .get(APPROVAL_POLICY_KEY)
            .and_then(serde_json::Value::as_str)
            .unwrap();
        assert_eq!(raw, name, "stored value must be the bare lowercase name");
    }
}

#[test]
fn temperature_override_sets_clears_and_reads() {
    // The temperature override lets a session dial generation temperature
    // independent of the selected agent's configured default. Setting,
    // clearing, and reading must all behave as documented.
    let mut meta = SessionMetadata::new();

    // None on a fresh session.
    assert!(temperature_override(&meta).is_none());

    // Some sets the key and reads back.
    apply_temperature(&mut meta, Some(0.2));
    assert_eq!(temperature_override(&meta), Some(0.2));

    // A different value replaces it.
    apply_temperature(&mut meta, Some(1.5));
    assert_eq!(temperature_override(&meta), Some(1.5));

    // None clears it.
    apply_temperature(&mut meta, None);
    assert!(temperature_override(&meta).is_none());
    assert!(!meta.metadata.contains_key(TEMPERATURE_OVERRIDE_KEY));
}

#[test]
fn temperature_round_trips_exactly_without_f32_noise() {
    // Regression guard: an f32 round-trip of the override would widen to
    // 0.4000000059604645 — that noise would leak onto the GET payload (CLI
    // --json; the desktop Session Settings prefill). The stored JSON number
    // must be exactly what the operator set.
    let mut meta = SessionMetadata::new();
    apply_temperature(&mut meta, Some(0.4));
    assert_eq!(
        meta.metadata.get(TEMPERATURE_OVERRIDE_KEY),
        Some(&serde_json::json!(0.4))
    );
    assert_eq!(temperature_override(&meta), Some(0.4));
    // A fractional value with more precision is preserved too.
    apply_temperature(&mut meta, Some(0.75));
    assert_eq!(
        meta.metadata.get(TEMPERATURE_OVERRIDE_KEY),
        Some(&serde_json::json!(0.75))
    );
}

#[test]
fn temperature_override_rejects_out_of_range() {
    let mut meta = SessionMetadata::new();

    // apply_temperature refuses to store out-of-range values.
    apply_temperature(&mut meta, Some(-0.1));
    assert!(temperature_override(&meta).is_none());
    apply_temperature(&mut meta, Some(2.1));
    assert!(temperature_override(&meta).is_none());

    // Boundary values are accepted.
    apply_temperature(&mut meta, Some(0.0));
    assert_eq!(temperature_override(&meta), Some(0.0));
    apply_temperature(&mut meta, Some(2.0));
    assert_eq!(temperature_override(&meta), Some(2.0));

    // A raw out-of-range JSON value stored under the key is also rejected
    // on read (defensive — a stale or hand-edited value falls back rather
    // than pinning generation).
    meta.metadata
        .insert(TEMPERATURE_OVERRIDE_KEY.to_string(), serde_json::json!(5.0));
    assert!(temperature_override(&meta).is_none());

    // Non-numeric is rejected on read too.
    meta.metadata.insert(
        TEMPERATURE_OVERRIDE_KEY.to_string(),
        serde_json::json!("hot"),
    );
    assert!(temperature_override(&meta).is_none());
}

#[test]
fn bool_overrides_set_clear_and_read() {
    // send_reasoning_in_history and compact_mode share the bool shape.
    let mut meta = SessionMetadata::new();
    // Fresh session → no override.
    assert!(send_reasoning_in_history_override(&meta).is_none());
    assert!(compact_mode_override(&meta).is_none());

    // Set true, read back, flip to false, clear.
    apply_send_reasoning_in_history(&mut meta, Some(true));
    assert_eq!(send_reasoning_in_history_override(&meta), Some(true));
    apply_send_reasoning_in_history(&mut meta, Some(false));
    assert_eq!(send_reasoning_in_history_override(&meta), Some(false));
    apply_send_reasoning_in_history(&mut meta, None);
    assert!(send_reasoning_in_history_override(&meta).is_none());
    assert!(!meta.metadata.contains_key(SEND_REASONING_OVERRIDE_KEY));

    // Same for compact_mode.
    apply_compact_mode(&mut meta, Some(true));
    assert_eq!(compact_mode_override(&meta), Some(true));
    apply_compact_mode(&mut meta, None);
    assert!(compact_mode_override(&meta).is_none());

    // A non-bool stored value reads back as None (defensive fallback).
    meta.metadata.insert(
        COMPACT_MODE_OVERRIDE_KEY.to_string(),
        serde_json::json!("yes"),
    );
    assert!(compact_mode_override(&meta).is_none());
}

#[test]
fn plan_mode_override_set_clear_and_read() {
    // plan_mode stores `true` as a key; `Some(false)` and `None` both
    // remove the key (false == default == "off", so there is nothing to
    // persist). This matches how the approval gate clears the override on
    // approval — the post-approval run reads the agent default.
    let mut meta = SessionMetadata::new();
    assert!(plan_mode_override(&meta).is_none());

    // Enable → reads back as Some(true), key present.
    apply_plan_mode(&mut meta, Some(true));
    assert_eq!(plan_mode_override(&meta), Some(true));
    assert!(meta.metadata.contains_key(PLAN_MODE_OVERRIDE_KEY));

    // Some(false) is treated as "off" — key removed, reads as None.
    apply_plan_mode(&mut meta, Some(false));
    assert!(plan_mode_override(&meta).is_none());
    assert!(!meta.metadata.contains_key(PLAN_MODE_OVERRIDE_KEY));

    // Re-enable, then None clears it.
    apply_plan_mode(&mut meta, Some(true));
    assert_eq!(plan_mode_override(&meta), Some(true));
    apply_plan_mode(&mut meta, None);
    assert!(plan_mode_override(&meta).is_none());

    // A non-bool stored value reads back as None (defensive fallback).
    meta.metadata
        .insert(PLAN_MODE_OVERRIDE_KEY.to_string(), serde_json::json!("on"));
    assert!(plan_mode_override(&meta).is_none());
}

#[test]
fn swarm_tools_override_set_clear_and_read() {
    // swarm_tools stores `true` as a key; `Some(false)` and `None` both
    // remove the key (false == default == "held out of the surface", so
    // there is nothing to persist).
    let mut meta = SessionMetadata::new();
    assert!(swarm_tools_override(&meta).is_none());

    // Enable → reads back as Some(true), key present.
    apply_swarm_tools(&mut meta, Some(true));
    assert_eq!(swarm_tools_override(&meta), Some(true));
    assert!(meta.metadata.contains_key(SWARM_TOOLS_OVERRIDE_KEY));

    // Some(false) is treated as "held out" — key removed, reads as None.
    apply_swarm_tools(&mut meta, Some(false));
    assert!(swarm_tools_override(&meta).is_none());
    assert!(!meta.metadata.contains_key(SWARM_TOOLS_OVERRIDE_KEY));

    // Re-enable, then None clears it.
    apply_swarm_tools(&mut meta, Some(true));
    assert_eq!(swarm_tools_override(&meta), Some(true));
    apply_swarm_tools(&mut meta, None);
    assert!(swarm_tools_override(&meta).is_none());

    // A non-bool stored value reads back as None (defensive fallback).
    meta.metadata.insert(
        SWARM_TOOLS_OVERRIDE_KEY.to_string(),
        serde_json::json!("on"),
    );
    assert!(swarm_tools_override(&meta).is_none());
}

#[test]
fn domain_tools_admission_persists_and_clears() {
    let mut meta = SessionMetadata::new();
    assert!(domain_tools_admission(&meta).is_none());

    let names = vec!["benchmark_inspect".to_string(), "canvas".to_string()];
    apply_domain_tools_admission(&mut meta, &names);
    assert_eq!(domain_tools_admission(&meta), Some(names));

    // An empty slice removes the key (nothing admitted == default).
    apply_domain_tools_admission(&mut meta, &[]);
    assert!(domain_tools_admission(&meta).is_none());
    assert!(!meta.metadata.contains_key(DOMAIN_TOOLS_ADMISSION_KEY));

    // A non-string entry reads back as None (defensive fallback), not a panic.
    meta.metadata.insert(
        DOMAIN_TOOLS_ADMISSION_KEY.to_string(),
        serde_json::json!(["benchmark_inspect", 7]),
    );
    assert!(domain_tools_admission(&meta).is_none());
}

#[test]
fn domain_tools_for_message_matches_triggers_case_insensitively() {
    // The benchmark trio is mode-gated: benchmark words match nothing (its
    // admission surfaces are the operator's, not the message's).
    let bench_words = domain_tools_for_message("Run the OXMARK-14 suite and show the scorecard");
    assert!(
        bench_words.is_empty(),
        "benchmark words must admit nothing: {bench_words:?}"
    );

    let names = domain_tools_for_message("open the CANVAS tab and recall the previous session");
    assert!(names.contains(&"canvas"));
    assert!(names.contains(&"recall_sessions"));
    assert!(!names.contains(&"benchmark_inspect"));

    // "router" admits the probe; "summaries" (substring) admits summarize_paths.
    let routing = domain_tools_for_message("Which brain does the ROUTER pick in auto mode?");
    assert!(routing.contains(&"router_probe"));
    let summary = domain_tools_for_message("Please summarize the docs directory");
    assert!(summary.contains(&"summarize_paths"));

    // An ordinary coding send admits nothing.
    assert!(domain_tools_for_message("fix the failing test in src/lib.rs").is_empty());

    // The mode-gated family — the wave family (swarm gate), the benchmark
    // trio and the deferred core dupes (operator surface + discovery) —
    // carries no triggers: no message can admit them, only their owning
    // mechanisms do. Every other entry stays reachable through at least one
    // trigger.
    for tool in DOMAIN_TOOLS {
        if [
            "swarm_spawn",
            "swarm_apply",
            "swarm_status",
            "swarm_steer",
            "benchmark_control",
            "benchmark_inspect",
            "benchmark_query",
            "workspace_patch",
            "apply_patch",
            "update_plan",
            "enter_plan_mode",
        ]
        .contains(&tool.name)
        {
            assert!(
                tool.triggers.is_empty(),
                "{} is mode-gated and must declare no triggers",
                tool.name
            );
        } else {
            assert!(
                !tool.triggers.is_empty(),
                "{} must declare at least one trigger",
                tool.name
            );
        }
    }
}

#[test]
fn unknown_domain_tool_names_reports_only_unknown() {
    let known: Vec<String> = DOMAIN_TOOLS
        .iter()
        .take(2)
        .map(|tool| tool.name.to_string())
        .collect();
    let mut submitted = known.clone();
    submitted.push("canvas_typo".to_string());
    assert_eq!(
        unknown_domain_tool_names(&submitted),
        vec!["canvas_typo".to_string()]
    );
    assert!(unknown_domain_tool_names(&known).is_empty());
}

#[test]
fn domain_tools_request_round_trips() {
    let set: crate::api::SessionDomainToolsRequest = serde_json::from_value(serde_json::json!(
        { "domain_tools": ["canvas", "recall_sessions"] }
    ))
    .unwrap();
    assert_eq!(
        set.domain_tools,
        Some(vec!["canvas".to_string(), "recall_sessions".to_string()])
    );

    // `null` and `{}` both mean "clear" (the serde default).
    let cleared: crate::api::SessionDomainToolsRequest =
        serde_json::from_value(serde_json::json!({ "domain_tools": null })).unwrap();
    assert_eq!(cleared.domain_tools, None);
    let empty: crate::api::SessionDomainToolsRequest =
        serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(empty.domain_tools, None);
}

#[test]
fn route_next_arms_disarms_and_reads() {
    let mut meta = SessionMetadata::new();
    assert!(!route_next_armed(&meta));

    apply_route_next(&mut meta, true);
    assert!(route_next_armed(&meta));
    assert!(meta.metadata.contains_key(ROUTE_NEXT_KEY));

    apply_route_next(&mut meta, false);
    assert!(!route_next_armed(&meta));
    assert!(!meta.metadata.contains_key(ROUTE_NEXT_KEY));

    // A non-bool stored value reads back as disarmed (defensive fallback).
    meta.metadata
        .insert(ROUTE_NEXT_KEY.to_string(), serde_json::json!("on"));
    assert!(!route_next_armed(&meta));
}

#[test]
fn numeric_overrides_set_clear_and_enforce_floor() {
    // max_history_window (floor 1) and max_tool_output_chars (floor 128).
    let mut meta = SessionMetadata::new();
    assert!(max_history_window_override(&meta).is_none());
    assert!(max_tool_output_chars_override(&meta).is_none());

    // Set within range, read back.
    apply_max_history_window(&mut meta, Some(20));
    assert_eq!(max_history_window_override(&meta), Some(20));
    apply_max_tool_output_chars(&mut meta, Some(4000));
    assert_eq!(max_tool_output_chars_override(&meta), Some(4000));

    // Below floor is rejected on apply (not stored).
    apply_max_history_window(&mut meta, Some(0));
    assert_eq!(max_history_window_override(&meta), Some(20), "0 not stored");
    apply_max_tool_output_chars(&mut meta, Some(127));
    assert_eq!(
        max_tool_output_chars_override(&meta),
        Some(4000),
        "127 not stored"
    );

    // Boundary floors are accepted.
    apply_max_history_window(&mut meta, Some(1));
    assert_eq!(max_history_window_override(&meta), Some(1));
    apply_max_tool_output_chars(&mut meta, Some(128));
    assert_eq!(max_tool_output_chars_override(&meta), Some(128));

    // None clears.
    apply_max_history_window(&mut meta, None);
    assert!(max_history_window_override(&meta).is_none());
    apply_max_tool_output_chars(&mut meta, None);
    assert!(max_tool_output_chars_override(&meta).is_none());

    // A below-floor raw value stored under the key is rejected on read too.
    meta.metadata.insert(
        MAX_HISTORY_WINDOW_OVERRIDE_KEY.to_string(),
        serde_json::json!(0),
    );
    assert!(max_history_window_override(&meta).is_none());
}

#[test]
fn objective_sets_clears_and_reads() {
    let mut meta = SessionMetadata::new();
    assert!(session_objective(&meta).is_none());

    apply_objective(&mut meta, Some("  Build feature X with auth and tests  "));
    // Stored trimmed.
    assert_eq!(
        session_objective(&meta).as_deref(),
        Some("Build feature X with auth and tests")
    );

    // Clear via None.
    apply_objective(&mut meta, None);
    assert!(session_objective(&meta).is_none());

    // Clear via empty string.
    apply_objective(&mut meta, Some("   "));
    assert!(session_objective(&meta).is_none());
}

#[test]
fn objective_rejects_malformed_on_read() {
    let mut meta = SessionMetadata::new();
    // A non-string value is treated as unset.
    meta.metadata
        .insert(SESSION_OBJECTIVE_KEY.to_string(), serde_json::json!(42));
    assert!(session_objective(&meta).is_none());
}

#[test]
fn todos_round_trip() {
    let mut meta = SessionMetadata::new();
    assert!(session_todos(&meta).is_empty());

    let items = vec![
        TodoItem {
            title: "Write auth client".to_string(),
            status: "done".to_string(),
            note: None,
        },
        TodoItem {
            title: "Add retry logic".to_string(),
            status: "in_progress".to_string(),
            note: Some("exploring backoff".to_string()),
        },
        TodoItem {
            title: "Write tests".to_string(),
            status: "pending".to_string(),
            note: None,
        },
    ];
    apply_todos(&mut meta, &items);
    let back = session_todos(&meta);
    assert_eq!(back.len(), 3);
    assert_eq!(back[0].title, "Write auth client");
    assert_eq!(back[0].status, "done");
    assert!(back[0].note.is_none());
    assert_eq!(back[1].status, "in_progress");
    assert_eq!(back[1].note.as_deref(), Some("exploring backoff"));
}

#[test]
fn todos_clear_when_empty() {
    let mut meta = SessionMetadata::new();
    apply_todos(
        &mut meta,
        &[TodoItem {
            title: "one task".to_string(),
            status: "pending".to_string(),
            note: None,
        }],
    );
    assert!(!session_todos(&meta).is_empty());
    // Passing an empty slice removes the key entirely.
    apply_todos(&mut meta, &[]);
    assert!(session_todos(&meta).is_empty());
    assert!(!meta.metadata.contains_key(SESSION_TODOS_KEY));
}

#[test]
fn todos_survive_malformed_on_read() {
    let mut meta = SessionMetadata::new();
    // A corrupt stored value is treated as "no todos" rather than erroring.
    meta.metadata.insert(
        SESSION_TODOS_KEY.to_string(),
        serde_json::json!("not-an-array"),
    );
    assert!(session_todos(&meta).is_empty());
}

#[test]
fn grug_roster_round_trips_and_clears() {
    let mut meta = SessionMetadata::new();
    assert!(grug_roster_override(&meta).is_none());
    assert_eq!(GrugSurface::default(), GrugSurface::Auto);

    let roster = GrugRoster {
        surface: Some("on".to_string()),
        workers: Some(vec!["flash".to_string(), "coder".to_string()]),
        worker_reasoning: Some(
            [("flash".to_string(), "high".to_string())]
                .into_iter()
                .collect(),
        ),
        direct_writes: Some(false),
        full_access_children: Some(true),
        worker_count: Some(24),
    };
    apply_grug_roster(&mut meta, Some(roster.clone()));

    let read = grug_roster_override(&meta).expect("roster must read back");
    assert_eq!(read, roster);
    assert_eq!(read.surface(), GrugSurface::On);
    // Deterministic storage: the reasoning map is a BTreeMap, so re-applying
    // an equal roster serializes byte-identically (provider prefix stability).
    let mut meta2 = SessionMetadata::new();
    apply_grug_roster(&mut meta2, Some(roster));
    assert_eq!(
        meta.metadata.get(GRUG_ROSTER_KEY),
        meta2.metadata.get(GRUG_ROSTER_KEY)
    );

    // None clears; an all-empty payload also clears (nothing to persist).
    apply_grug_roster(&mut meta, None);
    assert!(grug_roster_override(&meta).is_none());
    assert!(!meta.metadata.contains_key(GRUG_ROSTER_KEY));
    apply_grug_roster(&mut meta, Some(GrugRoster::default()));
    assert!(!meta.metadata.contains_key(GRUG_ROSTER_KEY));

    // A non-object stored value reads back as None (defensive fallback), and
    // an unparseable surface string resolves to Auto.
    meta.metadata
        .insert(GRUG_ROSTER_KEY.to_string(), serde_json::json!([1]));
    assert!(grug_roster_override(&meta).is_none());
    meta.metadata.insert(
        GRUG_ROSTER_KEY.to_string(),
        serde_json::json!({"surface": "loud"}),
    );
    assert_eq!(
        grug_roster_override(&meta).unwrap().surface(),
        GrugSurface::Auto
    );
}

#[test]
fn grug_surface_parse_covers_the_pill_states() {
    assert_eq!(GrugSurface::parse("auto"), Some(GrugSurface::Auto));
    assert_eq!(GrugSurface::parse("on"), Some(GrugSurface::On));
    assert_eq!(GrugSurface::parse("off"), Some(GrugSurface::Off));
    assert_eq!(GrugSurface::parse("ON"), None);
    assert_eq!(GrugSurface::parse(""), None);
    assert_eq!(GrugSurface::Auto.as_str(), "auto");
    assert_eq!(GrugSurface::On.as_str(), "on");
    assert_eq!(GrugSurface::Off.as_str(), "off");
}

#[test]
fn explicit_grug_off_retires_a_stale_swarm_launch_stamp() {
    // The launch stamp outranks the surface at the tool gate (a launched wave
    // must not be de-armed mid-flight), so a session launched once keeps
    // `oxagent.swarm_tools = true` forever. An explicit Off is the operator
    // saying "not this thread any more": the roster write retires the stamp in
    // the same metadata write, so the next ordinary send resolves the family
    // off its surface instead of inheriting the old launch.
    let mut meta = SessionMetadata::new();
    apply_swarm_tools(&mut meta, Some(true));
    assert_eq!(swarm_tools_override(&meta), Some(true));

    apply_grug_roster(
        &mut meta,
        Some(GrugRoster {
            surface: Some("off".to_string()),
            ..GrugRoster::default()
        }),
    );
    assert_eq!(
        grug_roster_override(&meta).unwrap().surface(),
        GrugSurface::Off
    );
    assert_eq!(
        swarm_tools_override(&meta),
        None,
        "an explicit Off must retire the stale launch stamp"
    );

    // On and Auto leave the stamp alone: On is the operator granting the
    // family, and Auto (the default) never asserts anything about it.
    apply_swarm_tools(&mut meta, Some(true));
    apply_grug_roster(
        &mut meta,
        Some(GrugRoster {
            surface: Some("on".to_string()),
            ..GrugRoster::default()
        }),
    );
    assert_eq!(swarm_tools_override(&meta), Some(true));
    apply_grug_roster(
        &mut meta,
        Some(GrugRoster {
            surface: Some("auto".to_string()),
            ..GrugRoster::default()
        }),
    );
    assert_eq!(swarm_tools_override(&meta), Some(true));
}

#[test]
fn additional_workspaces_override_reads_arrays_and_clears_on_null() {
    // The per-session additional-workspace roots: a JSON array of absolute
    // path strings. Present (possibly empty) = the override; unset, `null`,
    // or a non-array = None (fall back to `[agent] additional_workspaces`).
    let mut meta = SessionMetadata::new();

    assert_eq!(additional_workspaces_override(&meta), None);

    // Null clears — the configured list applies again.
    meta.metadata.insert(
        ADDITIONAL_WORKSPACES_KEY.to_string(),
        serde_json::Value::Null,
    );
    assert_eq!(additional_workspaces_override(&meta), None);

    // A non-array value is not an override.
    meta.metadata.insert(
        ADDITIONAL_WORKSPACES_KEY.to_string(),
        serde_json::json!("/tmp/roots/a"),
    );
    assert_eq!(additional_workspaces_override(&meta), None);

    // An array — including an empty one — IS the override.
    meta.metadata
        .insert(ADDITIONAL_WORKSPACES_KEY.to_string(), serde_json::json!([]));
    assert_eq!(
        additional_workspaces_override(&meta),
        Some(Vec::<String>::new())
    );

    meta.metadata.insert(
        ADDITIONAL_WORKSPACES_KEY.to_string(),
        serde_json::json!(["/tmp/roots/a", "/tmp/roots/b"]),
    );
    assert_eq!(
        additional_workspaces_override(&meta),
        Some(vec!["/tmp/roots/a".to_string(), "/tmp/roots/b".to_string()])
    );
}
