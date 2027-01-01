use super::transport_state::constant_time_eq;
use super::*;

pub fn build_rest_router(state: TransportState) -> Router {
    let protected_api = Router::new()
        .route("/api/v1/info", get(system::info_endpoint))
        .route("/api/v1/fleet", get(system::fleet_endpoint))
        .route("/api/v1/voice/polish", post(voice::polish_voice_text))
        .route(
            "/api/v1/gateway-settings",
            get(system::get_gateway_settings).patch(system::update_gateway_settings),
        )
        .route(
            "/api/v1/agent-loop-settings",
            get(system::get_agent_loop_settings).patch(system::update_agent_loop_settings),
        )
        .route(
            "/api/v1/agent-settings",
            get(system::get_agent_settings).patch(system::update_agent_settings),
        )
        .route(
            "/api/v1/provider-config",
            get(provider_config::get_provider_config),
        )
        .route(
            "/api/v1/provider-config/models/discover",
            post(provider_config::discover_provider_models),
        )
        .route(
            "/api/v1/provider-config/thinking-preview",
            post(provider_config::preview_thinking),
        )
        .route(
            "/api/v1/provider-config/providers/:id",
            put(provider_config::upsert_provider_config)
                .delete(provider_config::delete_provider_config),
        )
        .route(
            "/api/v1/provider-config/providers/:id/role",
            patch(provider_config::set_provider_role),
        )
        .route(
            "/api/v1/provider-config/providers/:id/archive",
            patch(provider_config::set_provider_archived),
        )
        .route(
            "/api/v1/provider-config/chatgpt/auth/start",
            post(chatgpt_auth::start_chatgpt_auth),
        )
        .route(
            "/api/v1/provider-config/chatgpt/auth/status",
            get(chatgpt_auth::chatgpt_auth_status),
        )
        .route(
            "/api/v1/provider-config/chatgpt/auth/logout",
            post(chatgpt_auth::chatgpt_auth_logout),
        )
        .route(
            "/api/v1/provider-config/connections/:id",
            put(provider_config::upsert_connection).delete(provider_config::delete_connection),
        )
        .route(
            "/api/v1/provider-config/connections/:id/archive",
            patch(provider_config::set_connection_archived),
        )
        .route(
            "/api/v1/system-prompts",
            get(prompt_presets::list_system_prompts),
        )
        .route(
            "/api/v1/system-prompts/preview",
            post(prompt_presets::preview_prompt),
        )
        .route("/api/v1/sessions", get(session_lifecycle::list_sessions))
        .route("/api/v1/sessions", post(session_lifecycle::create_session))
        // Static segment wins over `:id`, so `/search` never collides with
        // session ids (axum prefers static over param matches).
        .route(
            "/api/v1/sessions/search",
            get(session_lifecycle::search_sessions),
        )
        .route("/api/v1/sessions/:id", get(session_lifecycle::get_session))
        .route(
            "/api/v1/sessions/:id",
            patch(session_lifecycle::update_session),
        )
        .route(
            "/api/v1/sessions/:id",
            delete(session_lifecycle::delete_session),
        )
        .route(
            "/api/v1/sessions/:id/export",
            get(session_lifecycle::export_session),
        )
        .route(
            "/api/v1/sessions/:id/archive",
            post(session_lifecycle::archive_session),
        )
        .route(
            "/api/v1/sessions/:id/unarchive",
            post(session_lifecycle::unarchive_session),
        )
        .route(
            "/api/v1/sessions/:id/fork",
            post(session_lifecycle::fork_session),
        )
        .route(
            "/api/v1/sessions/:id/uploads",
            post(session_lifecycle::upload_session_attachment).layer(
                axum::extract::DefaultBodyLimit::max(
                    // The decoded cap lives in session_api; the wire body is
                    // base64 (4/3) plus the JSON envelope's slack.
                    session_api::MAX_UPLOAD_ATTACHMENT_BYTES * 4 / 3 + 1024 * 1024,
                ),
            ),
        )
        .route(
            "/api/v1/sessions/:id/history",
            get(session_lifecycle::get_session_history),
        )
        .route(
            "/api/v1/sessions/:id/delegations",
            get(delegations::get_delegations),
        )
        .route(
            "/api/v1/sessions/:id/agent",
            get(session_overrides::get_session_agent)
                .patch(session_overrides::update_session_agent),
        )
        .route(
            "/api/v1/sessions/:id/project",
            get(session_overrides::get_session_project)
                .patch(session_overrides::update_session_project),
        )
        .route(
            "/api/v1/sessions/:id/approval-policy",
            get(session_overrides::get_session_approval_policy)
                .patch(session_overrides::update_session_approval_policy),
        )
        .route(
            "/api/v1/sessions/:id/sandbox",
            get(session_overrides::get_session_sandbox_mode)
                .patch(session_overrides::update_session_sandbox_mode),
        )
        .route(
            "/api/v1/sessions/:id/temperature",
            get(session_overrides::get_session_temperature)
                .patch(session_overrides::update_session_temperature),
        )
        .route(
            "/api/v1/sessions/:id/autonomous",
            get(session_overrides::get_session_autonomous)
                .patch(session_overrides::update_session_autonomous),
        )
        .route(
            "/api/v1/sessions/:id/roster",
            get(session_overrides::get_session_roster)
                .patch(session_overrides::update_session_roster),
        )
        .route(
            "/api/v1/sessions/:id/reasoning-effort",
            get(session_overrides::get_session_reasoning_effort)
                .patch(session_overrides::update_session_reasoning_effort),
        )
        .route(
            "/api/v1/sessions/:id/system-prompt",
            get(session_overrides::get_session_system_prompt)
                .patch(session_overrides::update_session_system_prompt),
        )
        .route(
            "/api/v1/sessions/:id/send-reasoning",
            get(session_overrides::get_session_send_reasoning)
                .patch(session_overrides::update_session_send_reasoning),
        )
        .route(
            "/api/v1/sessions/:id/reasoning-replay-window",
            get(session_overrides::get_session_reasoning_replay_window)
                .patch(session_overrides::update_session_reasoning_replay_window),
        )
        .route(
            "/api/v1/sessions/:id/compression-threshold",
            get(session_overrides::get_session_compression_threshold)
                .patch(session_overrides::update_session_compression_threshold),
        )
        .route(
            "/api/v1/sessions/:id/compact-mode",
            get(session_overrides::get_session_compact_mode)
                .patch(session_overrides::update_session_compact_mode),
        )
        .route(
            "/api/v1/sessions/:id/plan-mode",
            get(session_overrides::get_session_plan_mode)
                .patch(session_overrides::update_session_plan_mode),
        )
        .route(
            "/api/v1/sessions/:id/swarm-tools",
            get(session_overrides::get_session_swarm_tools)
                .patch(session_overrides::update_session_swarm_tools),
        )
        .route(
            "/api/v1/sessions/:id/domain-tools",
            get(session_overrides::get_session_domain_tools)
                .patch(session_overrides::update_session_domain_tools),
        )
        .route(
            "/api/v1/sessions/:id/grug-roster",
            get(session_overrides::get_session_grug_roster)
                .patch(session_overrides::update_session_grug_roster),
        )
        .route(
            "/api/v1/sessions/:id/max-history-window",
            get(session_overrides::get_session_max_history_window)
                .patch(session_overrides::update_session_max_history_window),
        )
        .route(
            "/api/v1/sessions/:id/max-tool-output-chars",
            get(session_overrides::get_session_max_tool_output_chars)
                .patch(session_overrides::update_session_max_tool_output_chars),
        )
        .route(
            "/api/v1/sessions/:id/loop-posture",
            get(session_overrides::get_session_loop_posture)
                .patch(session_overrides::update_session_loop_posture),
        )
        .route(
            "/api/v1/sessions/:id/recovery-profile",
            get(session_overrides::get_session_recovery_profile)
                .patch(session_overrides::update_session_recovery_profile),
        )
        .route(
            "/api/v1/sessions/:id/objective",
            get(session_overrides::get_session_objective)
                .patch(session_overrides::update_session_objective),
        )
        .route(
            "/api/v1/sessions/:id/goal",
            get(goal_routes::get_session_goal)
                .patch(goal_routes::patch_session_goal)
                .delete(goal_routes::delete_session_goal),
        )
        .route(
            "/api/v1/sessions/:id/goal/progress",
            get(goal_routes::goal_progress_stream),
        )
        .route(
            "/api/v1/sessions/:id/goal/verify",
            post(goal_routes::retry_session_goal_verification),
        )
        .route(
            "/api/v1/sessions/:id/todos",
            get(session_work::get_session_todos),
        )
        .route(
            "/api/v1/sessions/:id/git-status",
            get(session_workspace::get_session_git_status),
        )
        .route(
            "/api/v1/sessions/:id/git-bootstrap",
            post(session_workspace::bootstrap_workspace_repo),
        )
        .route(
            "/api/v1/sessions/:id/project/tree",
            get(project_explorer::get_project_tree),
        )
        .route(
            "/api/v1/sessions/:id/project/files",
            get(project_explorer::get_project_files),
        )
        .route(
            "/api/v1/sessions/:id/project/file",
            get(project_explorer::get_project_file),
        )
        .route(
            "/api/v1/sessions/:id/project/file/raw",
            get(project_explorer::get_project_file_raw),
        )
        .route(
            "/api/v1/sessions/:id/project/diff",
            get(project_explorer::get_project_diff),
        )
        .route(
            "/api/v1/sessions/:id/canvas",
            get(canvas::get_canvas_tabs)
                .post(canvas::push_canvas_tab)
                .delete(canvas::clear_canvas_tabs),
        )
        .route(
            "/api/v1/sessions/:id/canvas/:tab_id",
            delete(canvas::close_canvas_tab),
        )
        .route(
            "/api/v1/sessions/:id/canvas/:tab_id/raw",
            get(canvas::get_canvas_tab_raw),
        )
        .route(
            "/api/v1/sessions/:id/message",
            post(messaging::send_message),
        )
        .route(
            "/api/v1/sessions/:id/stream",
            post(messaging::stream_message),
        )
        .route(
            "/api/v1/sessions/:id/work",
            get(session_work::get_session_work),
        )
        .route(
            "/api/v1/sessions/:id/briefing",
            get(session_work::get_session_briefing),
        )
        .route(
            "/api/v1/sessions/:id/context",
            get(session_work::get_session_context),
        )
        .route(
            "/api/v1/sessions/:id/compact",
            post(session_work::compact_session),
        )
        .route(
            "/api/v1/sessions/:id/stats",
            get(session_work::get_session_stats),
        )
        .route(
            "/api/v1/sessions/:id/checkpoints",
            get(session_workspace::list_checkpoints),
        )
        .route(
            "/api/v1/sessions/:id/checkpoints/restore",
            post(session_workspace::restore_checkpoint),
        )
        .route(
            "/api/v1/sessions/:id/checkpoints/:hash/diff",
            get(session_workspace::diff_checkpoint),
        )
        .route(
            "/api/v1/sessions/:id/undo",
            post(session_workspace::undo_session),
        )
        .route(
            "/api/v1/sessions/:id/diff",
            get(session_workspace::session_diff),
        )
        .route(
            "/api/v1/sessions/:id/commit-message",
            post(session_workspace::draft_commit_message),
        )
        .route(
            "/api/v1/sessions/:id/clear",
            post(session_workspace::clear_session),
        )
        .route(
            "/api/v1/sessions/:id/init",
            post(session_workspace::init_session),
        )
        .route(
            "/api/v1/sessions/:id/memory",
            get(session_workspace::get_project_memory)
                .put(session_workspace::put_project_memory)
                .delete(session_workspace::delete_project_memory),
        )
        .route(
            "/api/v1/sessions/:id/tasks",
            get(session_work::get_session_tasks).post(session_work::add_session_task),
        )
        .route(
            "/api/v1/sessions/:id/inbox/:item_id",
            delete(session_work::delete_session_inbox),
        )
        .route(
            "/api/v1/sessions/:id/inbox/:item_id/retry",
            post(session_work::retry_session_inbox),
        )
        .route(
            "/api/v1/sessions/:id/feedback",
            get(feedback::list_session_feedback),
        )
        .route(
            "/api/v1/sessions/:id/session-feedback",
            get(feedback::list_session_feedback_entries),
        )
        .route(
            "/api/v1/sessions/:id/session-feedback/:feedback_id",
            delete(feedback::delete_session_feedback_entry),
        )
        .route(
            "/api/v1/sessions/:id/messages/:message_id/feedback",
            put(feedback::put_message_feedback).delete(feedback::delete_message_feedback),
        )
        .route(
            "/api/v1/sessions/:id/guidance",
            get(session_work::get_session_guidance).post(session_work::add_session_guidance),
        )
        .route(
            "/api/v1/sessions/:id/schedules",
            get(session_work::get_session_schedules).post(session_work::add_session_schedule),
        )
        .route(
            "/api/v1/sessions/:id/schedules/:schedule_id",
            patch(session_work::update_session_schedule)
                .delete(session_work::delete_session_schedule),
        )
        .route(
            "/api/v1/sessions/:id/run",
            post(session_work::run_session_worker),
        )
        .route(
            "/api/v1/sessions/:id/swarm",
            post(session_api::run_swarm_goal),
        )
        .route(
            "/api/v1/sessions/:id/swarm/progress",
            get(session_api::swarm_progress_stream),
        )
        .route(
            "/api/v1/sessions/:id/swarm/board",
            get(session_api::get_wave_board).post(session_api::post_wave_board_note),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs",
            get(session_api::list_swarm_runs),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id",
            get(session_api::get_swarm_run),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/events",
            get(session_api::swarm_run_events_stream),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/cancel",
            post(session_api::cancel_swarm_run),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/children/:child_index/artifact",
            get(swarm_artifacts::get_child_artifact),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/children/:child_index/diff",
            get(swarm_artifacts::get_child_diff),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/children/:child_index/apply",
            post(swarm_artifacts::apply_child_artifact),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/children/:child_index/discard",
            post(swarm_artifacts::discard_child_artifact),
        )
        .route(
            "/api/v1/sessions/:id/swarm/runs/:run_id/children/:child_index/activity",
            patch(swarm_artifacts::update_child_activity),
        )
        .route(
            "/api/v1/swarm-settings",
            get(session_api::get_swarm_settings).patch(session_api::update_swarm_settings),
        )
        .route(
            "/api/v1/security-settings",
            get(security_routes::get_security_settings)
                .patch(security_routes::update_security_settings),
        )
        .route(
            "/api/v1/consult-settings",
            get(consult_routes::get_consult_settings)
                .patch(consult_routes::update_consult_settings),
        )
        .route(
            "/api/v1/config-file",
            get(config_file::get_config_file).put(config_file::update_config_file),
        )
        .route(
            "/api/v1/swarm-presets",
            get(swarm_presets_routes::list_swarm_presets)
                .post(swarm_presets_routes::create_swarm_preset),
        )
        .route(
            "/api/v1/swarm-presets/:id",
            get(swarm_presets_routes::get_swarm_preset)
                .patch(swarm_presets_routes::update_swarm_preset)
                .delete(swarm_presets_routes::delete_swarm_preset),
        )
        .route(
            "/api/v1/sessions/:id/router",
            post(router_api::run_router_message),
        )
        .route(
            "/api/v1/sessions/:id/router/runs",
            get(router_api::list_router_runs),
        )
        .route(
            "/api/v1/sessions/:id/router/runs/:run_id",
            get(router_api::get_router_run),
        )
        .route(
            "/api/v1/sessions/:id/router/runs/:run_id/events",
            get(router_api::router_run_events_stream),
        )
        .route(
            "/api/v1/sessions/:id/router/runs/:run_id/cancel",
            post(router_api::cancel_router_run),
        )
        .route(
            "/api/v1/brain-router-settings",
            get(router_api::get_brain_router_settings)
                .patch(router_api::update_brain_router_settings),
        )
        .route(
            "/api/v1/recovery-settings",
            get(recovery_api::get_recovery_settings).patch(recovery_api::update_recovery_settings),
        )
        .route(
            "/api/v1/memory-settings",
            get(memory_api::get_memory_settings).patch(memory_api::update_memory_settings),
        )
        .route("/api/v1/memory/purge", post(memory_api::purge_memory))
        .route(
            "/api/v1/sessions/:id/consults",
            get(session_work::get_session_consults),
        )
        .route(
            "/api/v1/sessions/:id/oxloop",
            get(session_lifecycle::get_session_runs),
        )
        .route(
            "/api/v1/flight-recorder/receipts",
            get(flight_recorder::list_receipts),
        )
        .route(
            "/api/v1/flight-recorder/receipts/:receipt_id",
            get(flight_recorder::get_receipt),
        )
        .route(
            "/api/v1/benchmarks",
            get(benchmarks::list_benchmarks).post(benchmarks::create_benchmark),
        )
        .route(
            // Registered before `/benchmarks/:benchmark_id` so the literal
            // path wins over the id parameter.
            "/api/v1/benchmarks/targets",
            get(benchmarks::list_benchmark_targets),
        )
        .route(
            // The external-target roster a benchmark can run on. A pier target
            // is config (`[benchmark.pier.targets]`), so these write through the
            // settings reload — same no-restart path every settings PATCH uses.
            // Registered before `/benchmarks/:benchmark_id` for the same literal
            // -path precedence reason as the roster route above.
            "/api/v1/benchmarks/pier-targets",
            get(pier_targets::list_pier_targets).post(pier_targets::create_pier_target),
        )
        .route(
            "/api/v1/benchmarks/pier-targets/:name",
            put(pier_targets::update_pier_target).delete(pier_targets::delete_pier_target),
        )
        .route(
            "/api/v1/benchmark-authoring",
            get(benchmarks::get_benchmark_authoring),
        )
        .route(
            "/api/v1/benchmark-authoring/fixture",
            post(benchmarks::create_fixture),
        )
        .route(
            "/api/v1/benchmarks/:benchmark_id",
            get(benchmarks::get_benchmark)
                .put(benchmarks::update_benchmark)
                .delete(benchmarks::delete_benchmark),
        )
        .route(
            "/api/v1/benchmarks/:benchmark_id/runs",
            post(benchmarks::create_benchmark_run).delete(benchmarks::delete_benchmark_runs),
        )
        .route(
            "/api/v1/benchmark-runs",
            get(benchmarks::list_benchmark_runs),
        )
        .route(
            "/api/v1/benchmark-runs/purge",
            post(benchmarks::purge_benchmark_runs),
        )
        .route(
            "/api/v1/benchmark-results",
            get(benchmarks::list_benchmark_results),
        )
        .route(
            "/api/v1/benchmark-analytics",
            get(benchmarks::get_benchmark_analytics),
        )
        .route(
            "/api/v1/agent-analytics",
            get(benchmarks::get_agent_analytics),
        )
        .route("/api/v1/usage-stats", get(usage::get_usage_stats))
        .route(
            "/api/v1/agent-runs/:run_id/usage",
            get(usage::get_agent_run_usage),
        )
        .route(
            "/api/v1/benchmark-analytics/pivot",
            post(benchmarks::pivot_benchmark_analytics),
        )
        .route(
            "/api/v1/benchmark-runs/:run_id",
            get(benchmarks::get_benchmark_run)
                .patch(benchmarks::update_benchmark_run)
                .delete(benchmarks::delete_benchmark_run),
        )
        .route("/api/v1/mcp/servers", get(mcp::list_mcp_servers))
        .route("/api/v1/mcp/enabled", patch(mcp::set_mcp_enabled))
        .route(
            "/api/v1/mcp/servers/:name/enabled",
            patch(mcp::set_mcp_server_enabled),
        )
        .route(
            "/api/v1/skills",
            get(skills::list_skills).post(skills::create_skill),
        )
        .route(
            "/api/v1/personas",
            get(personas::list_personas).post(personas::create_persona),
        )
        .route(
            "/api/v1/personas/:name",
            get(personas::get_persona).delete(personas::delete_persona),
        )
        .route("/api/v1/skills/import", post(skills::import_skills))
        .route(
            "/api/v1/skills/:name",
            get(skills::get_skill)
                .put(skills::update_skill)
                .delete(skills::delete_skill),
        )
        .route(
            "/api/v1/skills/:name/enabled",
            patch(skills::set_skill_enabled),
        )
        .route(
            "/api/v1/prompt-drafts",
            get(prompt_drafts::list_prompt_drafts).post(prompt_drafts::create_prompt_draft),
        )
        .route(
            "/api/v1/prompt-drafts/:id",
            get(prompt_drafts::get_prompt_draft)
                .put(prompt_drafts::update_prompt_draft)
                .delete(prompt_drafts::delete_prompt_draft),
        )
        .route(
            "/api/v1/benchmark-runs/:run_id/cancel",
            post(benchmarks::cancel_benchmark_run),
        )
        .route(
            // The operator's verdict on a `human_review` cell: the one write
            // path that can decide an unscored cell.
            "/api/v1/benchmark-runs/:run_id/tasks/:task_run_id/review",
            post(benchmarks::review_benchmark_task),
        )
        .route(
            "/api/v1/benchmark-runs/:run_id/tasks/:task_run_id/score",
            post(benchmarks::review_benchmark_task),
        )
        .route(
            // Retry ONE failed cell: drop it (and its sessions) and requeue the
            // run, whose resume path then executes exactly the missing cells.
            // The operator's recovery path for a cell that died of an
            // infrastructure fault without re-running the whole matrix.
            "/api/v1/benchmark-runs/:run_id/tasks/:task_run_id/retry",
            post(benchmarks::retry_benchmark_task),
        )
        .route(
            // What the cell produced, captured before its workspace was torn
            // down: the list inlines text artifacts, the wildcard serves bytes.
            "/api/v1/benchmark-runs/:run_id/tasks/:task_run_id/artifacts",
            get(benchmarks::list_benchmark_task_artifacts),
        )
        .route(
            "/api/v1/benchmark-runs/:run_id/tasks/:task_run_id/artifacts/*path",
            get(benchmarks::get_benchmark_task_artifact),
        )
        .route(
            "/api/v1/sessions/:id/oxloop/cancel",
            post(session_lifecycle::cancel_session_run),
        )
        .route(
            "/api/v1/sessions/:id/oxloop/approvals/:approval_id",
            post(session_approvals::resolve_oxloop_approval),
        )
        .route(
            "/api/v1/sessions/:id/oxloop/events",
            get(session_api::oxloop_events_stream),
        )
        .route(
            "/api/v1/sessions/:id/oxloop/live",
            get(session_api::session_live_turn),
        )
        .route(
            "/api/v1/sessions/:id/approvals",
            get(session_approvals::list_approvals),
        )
        // Oxloop-namespaced alias of the listing above. The resolve action
        // lives under `oxloop/approvals/:id`, so a monitoring client or CLI
        // operator naturally probes `GET …/oxloop/approvals` for the pending
        // set — and hit an axum unmatched-route 404 with an empty body while
        // approvals were pending (e2e audit F8). Both GET paths serve the
        // same handler; no behavioral difference.
        .route(
            "/api/v1/sessions/:id/oxloop/approvals",
            get(session_approvals::list_approvals),
        )
        .route(
            "/api/v1/sessions/:id/approved-prefixes",
            get(session_approvals::list_approved_prefixes)
                .delete(session_approvals::clear_approved_prefixes),
        )
        .route(
            "/api/v1/sessions/:id/view-state",
            post(session_view_state::post_view_state).get(session_view_state::get_view_state),
        )
        // The channel-level bus surface: cursor-gated SSE for streaming
        // clients, plain JSON for pollers (the desktop bus watcher). The
        // per-run oxloop.event envelope stays on the per-run streams.
        .route("/api/v1/events", get(global_events::global_events_stream))
        .route(
            "/api/v1/events/replay",
            get(global_events::global_events_replay),
        )
        // Web push (see crate::push): the browser subscribes its push
        // endpoint against the gateway's VAPID key; sends fire server-side
        // on run-terminal / approval-pending.
        .route("/api/v1/push/vapid-key", get(push_routes::vapid_key))
        .route("/api/v1/push/subscribe", post(push_routes::subscribe))
        .route("/api/v1/push/unsubscribe", post(push_routes::unsubscribe))
        .route(
            "/api/v1/command-center",
            get(command_center::command_center),
        )
        // The board's display threshold (`[command_center]`), board-only by
        // construction — no route here can stop a run or a goal.
        .route(
            "/api/v1/command-center-settings",
            get(command_center::get_command_center_settings)
                .patch(command_center::update_command_center_settings),
        )
        // The desktop's pairing modal watches this to learn that a scanned QR
        // became a live device; the events are recorded at the auth gate below
        // (see `crate::pairing_activity`).
        .route("/api/v1/pairing/activity", get(pairing::pairing_activity))
        // Per-device pairing (schema v73): the operator mints a 6-digit claim
        // code, the phone claims it for a revocable device token, and the
        // device list kicks one device without touching the master token.
        .route("/api/v1/pairing/code", post(pairing::issue_pairing_code))
        .route(
            "/api/v1/pairing/code/:id",
            delete(pairing::cancel_pairing_code),
        )
        // The collection answers both halves of the ledger: GET lists, DELETE
        // is the bulk Kick that clears a list accumulated before pairing became
        // one-at-a-time (this Mac's own master token is not a device row).
        .route(
            "/api/v1/devices",
            get(pairing::list_devices).delete(pairing::kick_all_devices),
        )
        // The literal `revoked` segment wins over `:device_id` (matchit
        // resolves static before param), and a device id is a UUID, so the
        // two routes can never collide on a real identifier.
        .route(
            "/api/v1/devices/revoked",
            axum::routing::delete(pairing::purge_revoked_devices),
        )
        .route(
            "/api/v1/devices/:device_id",
            axum::routing::delete(pairing::kick_device),
        )
        .route(
            "/api/v1/runs/:run_id/pause",
            post(command_center::pause_run),
        )
        .route(
            "/api/v1/runs/:run_id/resume",
            post(command_center::resume_run),
        )
        .route(
            "/api/v1/runs/:run_id/cancel",
            post(command_center::cancel_run),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_rest_api_key,
        ));

    Router::new()
        .route("/api/v1/health", get(system::health_endpoint))
        // The one unauthenticated `/api/v1` route, by design: the phone has no
        // credential until it claims one. The gate is the single-use 6-digit
        // claim code plus a per-peer failure throttle (see
        // `http::pairing::claim_pairing`).
        .route("/api/v1/pairing/claim", post(pairing::claim_pairing))
        // Embedded web UI (the desktop frontend's browser build): the
        // unauthenticated app shell + hashed assets. The shell is a login
        // screen, not a secret — every functional route stays behind the
        // token. Without an explicit override the shell follows pairing; an
        // embedded frontend bundle is required in either mode.
        .route("/", get(web_ui::index))
        .route("/assets/*path", get(web_ui::asset))
        // The web-push service worker. Scope rules require it at the root;
        // `no-cache` because an updated worker must be picked up promptly
        // (its own logic is versioned, not hashed).
        .route("/sw.js", get(web_ui::service_worker))
        // Canvas artifact documents: a framed document cannot send an
        // `Authorization` header, so this one carries a per-tab ticket in the
        // path (see `http::canvas::get_canvas_artifact_document`). It serves
        // the bytes the authenticated `/raw` route does, to a document that
        // gets its own origin — and therefore its own CSP — so a generated
        // page can load the libraries it references.
        .route(
            "/api/v1/canvas/artifacts/:session_id/:tab_id/:token",
            get(canvas::get_canvas_artifact_document),
        )
        .route(
            // Same ticket, addressed by path inside its scope: a benchmark page
            // that imports `./fixtures/…/vendor/…` resolves those imports
            // against its own URL, so it is fetched at `<token>/<path>` and its
            // siblings under the same captured cell directory.
            "/api/v1/canvas/artifacts/:session_id/:tab_id/:token/*path",
            get(canvas::get_canvas_artifact_document_path),
        )
        .merge(protected_api)
        .with_state(state)
}

async fn require_rest_api_key(
    State(state): State<TransportState>,
    mut request: Request,
    next: Next,
) -> axum::response::Response {
    match require_api_key(request.headers(), &state).await {
        Ok(identity) => {
            // A remote peer that authenticates *is* a paired device — the only
            // signal the pairing modal can act on (`pairing_activity`), since
            // the token rides the URL fragment and never reaches the server.
            // Read from the extensions rather than an extractor so a router
            // served without connect info (tests) yields no peer instead of a
            // rejection.
            if let Some(peer) = request
                .extensions()
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            {
                state.pairing_activity.record(peer.0);
                // A device-token request also stamps the device's presence.
                if let Some(identity) = &identity {
                    let registry = std::sync::Arc::clone(&state.device_registry);
                    let device_id = identity.device_id.clone();
                    let ip = peer.0.ip().to_string();
                    tokio::spawn(async move {
                        registry.record_seen(&device_id, &ip).await;
                    });
                }
            }
            // The device identity rides the extensions so the phone-profile
            // surfaces can key off it (delivery-profile enforcement is the
            // next slice; the seam is here).
            if let Some(identity) = identity {
                request.extensions_mut().insert(identity);
            }
            next.run(request).await
        }
        Err(error) => json_error_message(error),
    }
}

/// Authenticate one request. `Ok(Some(identity))` = a device token from the
/// paired-device registry; `Ok(None)` = the master token or a configured API
/// key; `Err` = rejected.
pub(in crate::http) async fn require_api_key(
    headers: &HeaderMap,
    state: &TransportState,
) -> Result<Option<crate::devices::DeviceIdentity>> {
    let key = headers
        .get("Authorization")
        .and_then(|header| header.to_str().ok())
        .and_then(|auth| auth.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|header| header.to_str().ok())
        })
        .ok_or_else(|| Error::Gateway("Missing Authorization or x-api-key header".to_string()))?;

    let expected = state
        .gateway_token
        .clone()
        .or_else(|| state.runtime.generation().config.gateway.auth.token.clone());
    // Constant-time comparison: a plain `==` on the bearer token leaks how
    // many leading bytes matched, and this compare runs on every request a
    // network peer sends — worth folding instead. The `matches!` guard keeps
    // the None (no token configured) and empty-key cases rejecting exactly as
    // the equality version did.
    if matches!(expected.as_deref(), Some(expected) if constant_time_eq(expected, key))
        || state.validate_api_key(key)
    {
        return Ok(None);
    }
    // The device-token class: only keys carrying the self-describing prefix
    // reach the registry, so a device token can never be confused with (or
    // compared against) the master credential.
    if crate::devices::is_device_token(key) {
        if let Some(identity) = state.device_registry.verify(key).await? {
            return Ok(Some(identity));
        }
    }
    Err(Error::Gateway("Invalid API key".to_string()))
}

#[cfg(test)]
mod catalog_tests {
    //! Standing surface equation for the route catalog (release-readiness
    //! Loop): every (path, method) registered on the Axum router must
    //! be documented in `docs/gateway-routes.md`, and every documented route
    //! must exist on the router. The routes doc is the single source of truth
    //! for the route surface (AGENTS.md Documentation Rules) — this test makes
    //! that claim mechanical instead of audited. It also rejects malformed
    //! rows in the two-column per-session-overrides table (a stray methods
    //! cell once broke the row shape there).

    const ROUTES_SRC: &str = include_str!("routes.rs");
    const ROUTES_DOC: &str = include_str!("../../../../docs/gateway-routes.md");
    /// The open probe registers outside `routes.rs`; the synthesis in
    /// [`registered_routes`] stands in for it and pins this exact string.
    const LIB_SRC: &str = include_str!("../lib.rs");

    /// Extract `(path, methods)` pairs from the router source: scan every
    /// `.route(` call with balanced parens (respecting string literals), take
    /// the first string literal as the path, and collect the HTTP-method
    /// helper calls inside. `/health` is registered in `lib.rs` and is
    /// documented alongside the rest.
    fn registered_routes() -> Vec<(String, Vec<String>)> {
        let methods = ["get", "post", "put", "patch", "delete"];
        let mut routes = Vec::new();
        let bytes = ROUTES_SRC.as_bytes();
        let mut i = 0;
        while let Some(rel) = ROUTES_SRC[i..].find(".route(") {
            let start = i + rel + ".route(".len();
            let mut depth = 1usize;
            let mut in_string = false;
            let mut j = start;
            while j < bytes.len() && depth > 0 {
                let c = bytes[j] as char;
                if c == '"' {
                    in_string = !in_string;
                } else if !in_string {
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
                        depth -= 1;
                    }
                }
                j += 1;
            }
            let body = &ROUTES_SRC[start..j - 1];
            // Router paths always start with `/`; a `.route(` occurrence in a
            // comment or string yields a non-path first literal — skip it.
            if let Some(path) = first_string_literal(body).filter(|p| p.starts_with('/')) {
                let mut found: Vec<String> = Vec::new();
                for m in methods {
                    let needle = format!("{m}(");
                    let mut from = 0;
                    while let Some(pos) = body[from..].find(&needle) {
                        let at = from + pos;
                        let before = body[..at].chars().last();
                        let boundary = before.is_none_or(|c| !c.is_alphanumeric() && c != '_');
                        if boundary {
                            found.push(m.to_uppercase());
                            break;
                        }
                        from = at + needle.len();
                    }
                }
                routes.push((path, found));
            }
            i = j;
        }
        // `/health` is synthesized because it registers outside this file
        // (`lib.rs`); the synthesis must not outlive the registration it
        // stands in for, or a moved/renamed open probe would stay green
        // while the router changed.
        assert!(
            LIB_SRC.contains(".route(\"/health\", get(health_check))"),
            "lib.rs no longer registers /health as the catalog synthesis \
             assumes (`.route(\"/health\", get(health_check))`) — update \
             the synthesis and the registration together"
        );
        routes.push(("/health".to_string(), vec!["GET".to_string()]));
        routes
    }

    fn first_string_literal(s: &str) -> Option<String> {
        let start = s.find('"')?;
        let mut end = start + 1;
        let bytes = s.as_bytes();
        while end < bytes.len() {
            if bytes[end] == b'\\' {
                end += 2;
                continue;
            }
            if bytes[end] == b'"' {
                return Some(s[start + 1..end].to_string());
            }
            end += 1;
        }
        None
    }

    /// Doc table cells wrap paths in backticks (`/api/v1/...`), not quotes.
    fn first_backtick_literal(s: &str) -> Option<String> {
        let start = s.find('`')?;
        let end = start + 1 + s[start + 1..].find('`')?;
        Some(s[start + 1..end].to_string())
    }

    /// Normalize dynamic segments so the doc's `:id` compares equal to the
    /// router's `:run_id` / `:hash` / `:child_index`.
    fn normalize(path: &str) -> String {
        path.split('/')
            .map(|seg| {
                if seg.starts_with(':') {
                    "<param>".to_string()
                } else {
                    seg.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Parse the documented routes out of the catalog's markdown tables.
    /// Three-column sections declare methods per row; the two-column
    /// per-session-overrides section declares them in its header ("all
    /// GET/PATCH"). A row in the two-column shape whose second cell smuggles
    /// a methods list is the malformed-row class — an error, not a route.
    fn documented_routes() -> Vec<(String, Vec<String>)> {
        let mut doc_routes = Vec::new();
        let mut two_col_section = false;
        for line in ROUTES_DOC.lines() {
            if line.starts_with("| Route |") {
                two_col_section = !line.contains("Methods");
                continue;
            }
            if !line.starts_with("| `/") {
                continue;
            }
            let cells: Vec<&str> = line
                .trim()
                .trim_matches('|')
                .split('|')
                .map(str::trim)
                .collect();
            let path = match first_backtick_literal(cells[0]) {
                Some(p) => p,
                None => continue,
            };
            if two_col_section {
                // The overrides header says every row is GET/PATCH; a second
                // cell that parses as a method list means a malformed row.
                let smuggled = cells.get(1).is_some_and(|c| {
                    c.split('/')
                        .all(|m| ["GET", "POST", "PUT", "PATCH", "DELETE", ""].contains(&m.trim()))
                        && !c.trim().is_empty()
                });
                assert!(
                    !smuggled,
                    "malformed overrides row for `{path}`: two-column table rows must not carry a methods cell (the section header declares GET/PATCH)"
                );
                doc_routes.push((path, vec!["GET".to_string(), "PATCH".to_string()]));
            } else {
                let method_cell = cells
                    .get(1)
                    .unwrap_or_else(|| panic!("route row for `{path}` has no methods cell"));
                let found: Vec<String> = method_cell
                    .split('/')
                    .map(str::trim)
                    .filter(|m| ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(m))
                    .map(String::from)
                    .collect();
                doc_routes.push((path, found));
            }
        }
        doc_routes
    }

    /// The routes that intentionally sit OUTSIDE the API-key gate, with the
    /// reason each one is public. Anything else in this router is behind
    /// `require_rest_api_key`.
    const PUBLIC_ROUTES: &[(&str, &str)] = &[
        ("/api/v1/health", "liveness probe for external monitors"),
        (
            "/api/v1/pairing/claim",
            "the phone has no credential until it claims one",
        ),
        ("/", "web-UI login shell — not a secret"),
        ("/assets/*path", "web-UI assets behind the same shell"),
        (
            "/sw.js",
            "push service worker; scope rules require it at the root",
        ),
        (
            "/api/v1/canvas/artifacts/:session_id/:tab_id/:token",
            "a framed artifact document cannot send an Authorization header; the per-tab ticket in the path is its credential",
        ),
        (
            "/api/v1/canvas/artifacts/:session_id/:tab_id/:token/*path",
            "the same ticket, addressed by path inside its scope: a page's own imports ride the credential that loaded the page",
        ),
    ];

    /// Byte offset of the `.layer(...)` that carries the API-key gate. Axum
    /// applies a layer to every route registered *before* it, so this offset
    /// is the exact boundary between the gated builder and the public one.
    fn api_key_gate_offset() -> usize {
        ROUTES_SRC
            .find(".layer(middleware::from_fn_with_state(")
            .expect("the API-key gate layer must still wrap the protected router")
    }

    /// Every registered `(path, methods)` pair, split by whether it lands
    /// before or after the gate — i.e. whether a request to it must present
    /// the REST API key.
    type RouteList = Vec<(String, Vec<String>)>;

    fn routes_by_auth() -> (RouteList, RouteList) {
        let gate = api_key_gate_offset();
        let mut search_from = 0usize;
        let mut gated = Vec::new();
        let mut open = Vec::new();
        while let Some(rel) = ROUTES_SRC[search_from..].find(".route(") {
            let at = search_from + rel;
            let start = at + ".route(".len();
            let mut depth = 1usize;
            let mut in_string = false;
            let mut j = start;
            while j < ROUTES_SRC.len() {
                let c = ROUTES_SRC.as_bytes()[j] as char;
                if c == '"' {
                    in_string = !in_string;
                } else if !in_string {
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                j += 1;
            }
            let body = &ROUTES_SRC[start..j];
            if let Some(path) = first_string_literal(body).filter(|p| p.starts_with('/')) {
                let mut found = Vec::new();
                for m in ["get", "post", "put", "patch", "delete"] {
                    let needle = format!("{m}(");
                    if body.contains(&needle) {
                        found.push(m.to_uppercase());
                    }
                }
                if at < gate {
                    gated.push((path, found));
                } else {
                    open.push((path, found));
                }
            }
            search_from = j;
        }
        (gated, open)
    }

    /// The auth gate is the one property of this router whose failure is
    /// silent: a route registered after the `.layer(...)` is served without
    /// a key, and nothing else in the suite notices — the catalog test still
    /// passes because the doc and the code agree, and the health test still
    /// passes because health *should* be open. This pins the boundary from
    /// both sides.
    #[test]
    fn api_key_gate_wraps_every_route_except_the_documented_public_ones() {
        let (gated, open) = routes_by_auth();
        assert!(
            !gated.is_empty(),
            "no routes found behind the gate — the scanner is broken, not the router"
        );

        let mut open_paths: Vec<String> = open.iter().map(|(p, _)| p.clone()).collect();
        open_paths.sort();
        let mut expected: Vec<String> = PUBLIC_ROUTES.iter().map(|(p, _)| p.to_string()).collect();
        expected.sort();

        assert_eq!(
            open_paths, expected,
            "the set of unauthenticated routes changed. Adding a route after the \
             `.layer(...)` line serves it with no API key, and removing one strands a \
             client. Each entry in PUBLIC_ROUTES must say why it is public."
        );

        // Every gated path is an `/api/v1` route: the public builder owns
        // `/`, `/assets/*path` and `/sw.js`, so a non-API path behind the gate
        // means the route belongs in the other builder.
        for (path, _) in &gated {
            assert!(
                path.starts_with("/api/v1"),
                "`{path}` is registered behind the API-key gate but is not an \
                 `/api/v1` route"
            );
        }
    }

    /// The gate must wrap the protected builder *before* it is merged into
    /// the outer router. Reversing those two lines compiles, passes the
    /// catalog test, and quietly serves every `/api/v1` route without a key.
    #[test]
    fn api_key_gate_is_applied_before_the_protected_router_is_merged() {
        let gate = api_key_gate_offset();
        let merge = ROUTES_SRC
            .find(".merge(protected_api)")
            .expect("protected_api must still be merged into the outer router");
        assert!(
            gate < merge,
            "the API-key `.layer(...)` must come before `.merge(protected_api)` — \
             axum layers only what is already registered"
        );
    }

    #[test]
    fn route_catalog_matches_registered_router() {
        let mut registered: Vec<(String, Vec<String>)> = registered_routes()
            .into_iter()
            .map(|(p, ms)| (normalize(&p), ms))
            .collect();
        registered.sort();

        let mut documented: Vec<(String, Vec<String>)> = documented_routes()
            .into_iter()
            .map(|(p, ms)| (normalize(&p), ms))
            .collect();
        documented.sort();

        let registered_set: std::collections::BTreeSet<_> = registered
            .iter()
            .flat_map(|(p, ms)| ms.iter().map(move |m| (p.clone(), m.clone())))
            .collect();
        let documented_set: std::collections::BTreeSet<_> = documented
            .iter()
            .flat_map(|(p, ms)| ms.iter().map(move |m| (p.clone(), m.clone())))
            .collect();

        let undocumented: Vec<_> = registered_set.difference(&documented_set).collect();
        let unregistered: Vec<_> = documented_set.difference(&registered_set).collect();
        assert!(
            undocumented.is_empty() && unregistered.is_empty(),
            "route catalog drift — update docs/gateway-routes.md in the same change as the router.\n  registered but NOT documented: {undocumented:?}\n  documented but NOT registered: {unregistered:?}"
        );
        assert!(
            !registered.is_empty(),
            "router extraction found no routes — the parser in this test is broken"
        );
    }

    /// Cell-level parity (`route_catalog_matches_registered_router`) cannot
    /// see structural damage: the release-readiness defect this pins was a
    /// table row spliced mid-edit — one description ended mid-word, its tail
    /// landed orphaned inside the NEXT row after that row's closing pipe —
    /// and every gate stayed green because both rows still parsed as
    /// path+method cells. Shape is checked where it lives: every data row
    /// must terminate with `|` and carry exactly its header's column count
    /// of unescaped cells.
    #[test]
    fn route_catalog_rows_keep_their_own_shape() {
        let mut columns: Option<usize> = None;
        let mut checked = 0usize;
        for line in ROUTES_DOC.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('|') {
                // Prose or blank: any open table is over.
                columns = None;
                continue;
            }
            let unescaped_pipes = trimmed.matches('|').count() - trimmed.matches("\\|").count();
            if trimmed.starts_with("| Route") {
                columns = Some(unescaped_pipes - 1);
                continue;
            }
            if trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                continue; // the dashes separator carries no cells
            }
            let expected = columns.expect("data row before a table header");
            assert!(
                trimmed.ends_with('|'),
                "catalog row does not terminate with `|` — a spliced edit \
                 leaves its tail orphaned inside the next row: {line}"
            );
            assert_eq!(
                unescaped_pipes - 1,
                expected,
                "catalog row carries {cells} unescaped cells against its \
                 table's {expected} columns: {line}",
                cells = unescaped_pipes - 1,
            );
            checked += 1;
        }
        assert!(
            checked > 100,
            "the shape linter parsed only {checked} rows — the catalog's \
             table shape changed; update this linter with it"
        );
    }
}
