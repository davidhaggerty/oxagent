use super::*;

pub const SQLITE_SCHEMA_VERSION: i64 = 107;

const SCHEMA_SQL: &str = include_str!("../../migrations/schema.sql");
pub(crate) const PROMPT_ASSETS_CURRENT_SCHEMA: &str =
    include_str!("../sql/merges/28_to_29_prompt_assets_current_schema.sql");

/// In-place forward migrations. Each entry carries an existing database one
/// schema version forward without rebuilding it — use for non-destructive
/// changes (add a column with a default, rename a column, rewrite a value).
///
/// The registry begins at schema v15 and must retain every shipped one-step
/// migration. Tagged v0.2.38/v0.2.39 databases are v18, so the v18 → v19
/// entry below is a released-data compatibility path. When a schema change
/// lands that an existing database can survive, append one `(from, sql)` entry
/// here instead of forcing a rebuild.
///
/// A gap here — a bumped `SQLITE_SCHEMA_VERSION` with no matching migration —
/// is recoverable only by rebuilding from the fresh schema (see `initialize`),
/// never by silent data loss.
pub(crate) const SCHEMA_MERGES: &[(i64, &str)] = &[
    // v15 → v16: capture the full git diff of agent workspace changes so the
    // workspace dir can be torn down deterministically without losing output.
    (
        15,
        include_str!("../sql/merges/15_to_16_receipt_changes_diff.sql"),
    ),
    // v16 → v17: per-task image attachments so a benchmark task can send a
    // vision input (e.g. a fixture screenshot) to the model. Default '[]'
    // keeps existing pure-reasoning tasks unchanged.
    (
        16,
        include_str!("../sql/merges/16_to_17_task_attachments.sql"),
    ),
    // v17 → v18: per-task override of the image-turn tool-disable heuristic,
    // so an agentic-vision benchmark task can carry an image AND keep tools
    // available (e.g. "look at this screenshot, then drive the browser").
    // Stored as 0/1 integer; default 0 preserves the current no-tools behavior.
    (
        17,
        include_str!("../sql/merges/17_to_18_image_turn_tools.sql"),
    ),
    // v18 → v19: per-message model attribution so the chat UI can show which
    // model produced each assistant turn. Nullable — existing rows, tool/user/
    // system messages stay NULL. Only assistant messages written by the runner
    // carry the active provider's model name.
    (18, include_str!("../sql/merges/18_to_19_message_model.sql")),
    // v19 → v20: Grug Swarm hierarchy link. A small-Brain session spawned by a
    // Big Brain's swarm_spawn tool records its parent session
    // (`parent_session_id`) and which wave of the run spawned it (`wave_index`).
    // Both nullable; non-swarm sessions are unaffected. The flat-sessions
    // design (one column link instead of nested trajectories) keeps "list this
    // run's small Brains" a flat query. See docs/grug-swarm.md §2.6.
    (
        19,
        include_str!("../sql/merges/19_to_20_swarm_session_lineage.sql"),
    ),
    // v20 → v21: Grug Swarm run + child persistence. Two new tables so the
    // gateway can restore active/completed swarm runs after a restart and the
    // desktop can reload a snapshot without depending solely on transient SSE.
    // CREATE TABLE IF NOT EXISTS is idempotent — a database that already has
    // these tables from the fresh-schema path is unaffected.
    (20, include_str!("../sql/merges/20_to_21_swarm_runs.sql")),
    // v21 → v22: persist per-child live activity (tool timeline + pending
    // approval card) so the desktop survives a reload mid-run. Both nullable
    // JSON columns — existing rows stay NULL until the next activity event.
    // See AUDIT_REPORT.md [P3] toolTimeline/pendingApproval not persisted.
    (
        21,
        include_str!("../sql/merges/21_to_22_swarm_child_activity.sql"),
    ),
    // v22 → v23: Brain Router run persistence. One new table so the gateway
    // can restore a router run after a restart and the desktop can reload a
    // snapshot without depending solely on transient SSE events. CREATE TABLE
    // IF NOT EXISTS is idempotent — a database that already has the table from
    // the fresh-schema path is unaffected.
    (22, include_str!("../sql/merges/22_to_23_router_runs.sql")),
    // v23 → v24: remove the self-improvement subsystem (the literal
    // "agent reflects on its own trajectories and writes lessons" loop). Drops
    // the two catalog tables it populated (`lessons`, `improvement_proposals`)
    // and the per-run `prompt_lessons_json` column the agent wrote its injected
    // lessons to. Non-destructive to everything else: sessions, messages,
    // benchmarks, receipts, runs all survive — only the self-improvement data
    // goes away, which is the point. ALTER TABLE … DROP COLUMN needs SQLite
    // 3.35.0+; the bundled libsqlite3-sys ships 3.45+.
    // NOTE — the one destructive migration in the chain: the memory policy says
    // destructive changes rebuild fresh (backed up to `<path>.bak.v<old>`)
    // instead of shipping a merge entry, but this shipped as a merge entry
    // (pre-policy) to avoid a full rebuild on the released upgrade path. The
    // dropped tables were internal to the removed subsystem, so the data loss
    // was intentional. Do not treat this entry as a precedent for new
    // destructive-in-chain migrations.
    (
        23,
        include_str!("../sql/merges/23_to_24_drop_self_improvement.sql"),
    ),
    // v24 → v25: add 'interrupted' to the agent_runs.status CHECK constraint
    // so the startup recovery sweep can mark crash-orphaned runs as
    // 'interrupted' (distinct from a genuine 'failed' run). SQLite can't ALTER
    // a CHECK in place, so this is a guarded table rebuild (rename → create with
    // the widened CHECK → copy rows → drop old → rename → re-create the index).
    // Runs with foreign_keys OFF inside apply_merge's transaction so the
    // dangling session_id FK during the swap doesn't error. All rows survive.
    (
        24,
        include_str!("../sql/merges/24_to_25_agent_runs_status_check.sql"),
    ),
    // v25 → v26: persist the assistant's reasoning/chain-of-thought text on the
    // messages row so it can be re-sent to the provider on subsequent turns
    // (gated by `[agent] send_reasoning_in_history`) and surfaced as its own
    // context-usage category. Nullable — only assistant messages written by the
    // runner carry a value; pre-v26 rows and non-assistant rows stay NULL. The
    // field already lived on the in-memory Message but was discarded on write
    // (and forced to None on read); this makes it durable like `model` (v18→v19).
    (
        25,
        include_str!("../sql/merges/25_to_26_message_reasoning_content.sql"),
    ),
    // v26 → v27: repair the four audit-table foreign keys left pointing at
    // agent_runs_v24 by the v24 agent_runs CHECK-constraint rebuild.
    (
        26,
        include_str!("../sql/merges/26_to_27_repair_audit_foreign_keys.sql"),
    ),
    // v27 → v28: provider connections + profiles move out of the TOML config
    // file and into SQLite. A connection owns one endpoint + one API key (the
    // key itself stays in the 0600 secrets.json file store; only the ref lives
    // here); profiles reference a connection and layer on model + behavior. The
    // runtime hydrates these into the in-memory Config at load/reload; existing
    // TOML [multi_agent.agents] blocks are auto-imported on first hydrate.
    (
        27,
        include_str!("../sql/merges/27_to_28_provider_tables.sql"),
    ),
    // v28 → v29: move inline profile system prompts into the prompt catalog.
    // Existing custom bodies become user-owned prompt assets and profiles are
    // rewritten to reference those assets. No prompt text is discarded.
    (28, include_str!("../sql/merges/28_to_29_prompt_assets.sql")),
    // v29 → v30: replace the removed operation-discriminated workspace tool
    // in persisted benchmark task allowlists with the canonical read/grep/glob
    // surface, and remove its obsolete built-in prompt asset. Historical run
    // receipts retain their original tool names for audit fidelity; executable
    // definitions are migrated so no live path depends on the removed name.
    (
        29,
        include_str!("../sql/merges/29_to_30_canonical_inspection_tools.sql"),
    ),
    // v30 → v31: migrate the persisted provider-profile values that were
    // written by the pre-long-horizon defaults. These rows are configuration,
    // not run history; leaving 24/20 in SQLite would silently override the new
    // 64-turn/40-message defaults loaded from the repository.
    (
        30,
        include_str!("../sql/merges/30_to_31_long_horizon_profile_defaults.sql"),
    ),
    // v31 → v32: persist configurable OxLoop recovery profiles separately
    // from provider profiles. Built-in rows are refreshed from the repository
    // definitions after the migration completes.
    (
        31,
        include_str!("../sql/merges/31_to_32_recovery_profiles.sql"),
    ),
    // v32 → v33: preserve token provenance, explicit reasoning counts,
    // visible-reasoning estimates, raw provider usage, and request attempts
    // on interactive agent audit rows. Existing rows remain unknown.
    (
        32,
        include_str!("../sql/merges/32_to_33_agent_usage_audit.sql"),
    ),
    // v33 → v34: persist append-only context checkpoints with retained tails
    // and structured tool/file facts so context can be rebuilt incrementally.
    (
        33,
        include_str!("../sql/merges/33_to_34_context_checkpoints.sql"),
    ),
    // v34 → v35: index the hot read paths (messages by (session, id),
    // benchmark_runs and agent_runs by global recency) and drop the redundant
    // idx_swarm_children_run (exact duplicate of the swarm_children PK). Pure
    // index changes — no data migration, fully idempotent.
    (34, include_str!("../sql/merges/34_to_35_query_indexes.sql")),
    // v35 → v36: classify every compaction attempt by its trigger.
    // Pre-existing rows stay 'unknown'.
    (
        35,
        include_str!("../sql/merges/35_to_36_compaction_reason.sql"),
    ),
    // v36 → v37: add the session FK to swarm_runs/router_runs (ON DELETE
    // CASCADE) and make recovery_settings.active_profile_id nullable with
    // ON DELETE SET NULL. Structural but
    // data-preserving — rebuilds the three tables via rename → create →
    // copy → drop, per the AGENTS.md schema policy (no row loss).
    (
        36,
        include_str!("../sql/merges/36_to_37_fk_constraint_rebuild.sql"),
    ),
    // v37 → v38: skill enable/disable overrides. A new
    // `skill_overrides` table keyed by (scope, name) records the operator's
    // per-skill enabled state; an absent row means enabled (default-on). Pure
    // addition — no existing table touched.
    (
        37,
        include_str!("../sql/merges/37_to_38_skill_overrides.sql"),
    ),
    // v38 → v39: per-run cache-hit accounting (automatic prefix caching —
    // DeepSeek's `prompt_cache_hit_tokens`, OpenRouter/GLM's nested
    // `cached_tokens`). Two additive columns on `agent_runs`; existing rows
    // default to 0. Powers the durable per-session cache-hit rate in
    // `session_stats` and the desktop's cache-hit meter.
    (
        38,
        include_str!("../sql/merges/38_to_39_agent_runs_cache_tokens.sql"),
    ),
    // v39 → v40: raw tool-call arguments on command approvals, so approval
    // surfaces (the desktop floater) can show what a file write will actually
    // do, not just the one-line command summary. Additive nullable column.
    (
        39,
        include_str!("../sql/merges/39_to_40_approval_arguments_json.sql"),
    ),
    // v40 → v41: per-task harness-feature opt-in for benchmark tasks. A cell
    // that sets `harness_features` (e.g. `["swarm"]`, `["consult"]`) has the
    // corresponding brokers wired into its RunBindings, so a benchmark can
    // measure ability *within* the harness (swarm delegation, small-brain
    // reach-up) instead of only isolated model quality. Default '[]' keeps
    // every existing task measurement-isolated.
    (
        40,
        include_str!("../sql/merges/40_to_41_task_harness_features.sql"),
    ),
    // v41 → v42: record which definition version a benchmark run executed, so
    // a rerun can refuse to re-execute against a changed definition (the
    // version-locked-snapshot honesty contract) instead of silently measuring
    // a different benchmark. Nullable — old runs predate the stamp.
    (
        41,
        include_str!("../sql/merges/41_to_42_run_definition_version.sql"),
    ),
    // v42 → v43: FTS5 literal search index over message content.
    // External-content table + sync triggers; the
    // rebuild command backfills rows that predate the index. Trigram
    // tokenizer keeps substring semantics with case-insensitive matching
    // (queries < 3 chars return nothing). Non-destructive: the messages
    // table is untouched.
    (42, include_str!("../sql/merges/42_to_43_messages_fts.sql")),
    // v43 → v44: durable operator message feedback — per-message
    // positive/negative rating with an optional note,
    // one row per (session, message). Additive: the `messages` table is
    // untouched; the FK cascades feedback away with its message/session.
    (
        43,
        include_str!("../sql/merges/43_to_44_message_feedback.sql"),
    ),
    // v44 → v45: durable session-level operator feedback — `/feedback <text>`
    // writes a row with no
    // model turn; the text never enters the model's context. Additive; the
    // FK cascades entries away with the session.
    (
        44,
        include_str!("../sql/merges/44_to_45_session_feedback.sql"),
    ),
    // v45 → v46: per-profile context window (tokens). An explicit operator
    // value that beats the built-in model catalog and the global
    // `[agent.loop]` default when resolving the context budget for the
    // profile's model. Nullable — NULL keeps catalog-or-global resolution.
    // No CHECK on the column: > 0 is enforced where the value is set, and a
    // constraint would block the DROP COLUMN the migration-chain tests use to
    // simulate pre-v46 databases.
    (
        45,
        include_str!("../sql/merges/45_to_46_profile_context_window.sql"),
    ),
    // v46 → v47: wall-clock reasoning duration on assistant messages, for
    // the transcript's "thought for Ns" line. Measured first→last reasoning
    // delta on the streaming path; NULL on turns without reasoning text and
    // on rows that predate the column.
    (
        46,
        include_str!("../sql/merges/46_to_47_message_reasoning_ms.sql"),
    ),
    // v47 → v48: dead-schema prune + read-path indexes.
    // Non-destructive to live data — every dropped column is either
    // never written (sessions.user_id, agent_compressed_summaries.run_id —
    // always NULL —, agent_flight_receipts.project_root) or write-only with
    // no reader (agent_run_steps.raw_usage_json; the structured token
    // accounting columns stay). `sessions.hidden` is a VIRTUAL generated
    // column (no storage, no row rewrite) over the `oxagent.hidden` metadata
    // key so list queries can filter benchmark bookkeeping sessions in SQL
    // instead of deserializing metadata to discard it in Rust. Indexes:
    // parent_session_id serves list_consult_runs (was a full sessions scan),
    // the receipts updated_at index serves unfiltered listings (was a full
    // scan + temp sort), and (updated_at DESC, id) replaces the plain
    // updated_at index so session lists need no tiebreak sort.
    (
        47,
        // Index statements are IF EXISTS / IF NOT EXISTS so the merge is
        // idempotent across partially-diverged shapes (a real v47 database
        // matches exactly; test simulations derived from the fresh schema may
        // already carry the new index names).
        include_str!("../sql/merges/47_to_48_dead_schema_prune.sql"),
    ),
    // v48 → v49: global prompt drafts — operator-authored reusable prompt
    // snippets saved from the composer and recalled via the `#` picker or the
    // Drafts modal. Additive and standalone (no session FK — the list is
    // global); `tags_json` is the hook for the planned group-by-project menu.
    (48, include_str!("../sql/merges/48_to_49_prompt_drafts.sql")),
    // v49 → v50: durable wave notes — the swarm wave board persisted at wave
    // drain so the operator's board read (#747) shows a completed run's
    // coordination trail + steers instead of going dead with the wave.
    // Additive and standalone (session FK cascade only).
    (
        49,
        include_str!("../sql/merges/49_to_50_swarm_wave_notes.sql"),
    ),
    // v50 → v51: index hygiene (index-only, no data touched). Adds
    // agent_run_events(session_id) — the sessions-FK cascade on the
    // highest-volume audit table was the only unindexed one, making every
    // session delete a full events scan (quadratic on clear_sessions and the
    // benchmark hidden-session purge); drops idx_message_feedback_session (a
    // pure duplicate of the PK's leading column); and moves the
    // scheduled_tasks / session_guidance / session_feedback per-session
    // indexes to the checklist/inbox family shape (session_id, created_at, id)
    // that the read queries actually order by, replacing the never-paired
    // (session_id, next_run_at) index.
    (50, include_str!("../sql/merges/50_to_51_index_hygiene.sql")),
    // v51 → v52: the vendor-prefixed api_mode renames to
    // the vendor-neutral 'messages' (its /v1/messages endpoint, alongside
    // 'chat_completions' and 'responses'). Rebuilds both provider tables with
    // the new CHECK constraint and rewrites stored values in the same pass;
    // provider_profiles is rebuilt as well so its child foreign key points at
    // the final parent table instead of the temporary rename.
    (
        51,
        include_str!("../sql/merges/51_to_52_messages_api_mode.sql"),
    ),
    // v52 → v53: cache-breakdown coverage accounting. Two additive agent_runs
    // columns — `cache_miss_tokens` (full-price input, accumulated only from
    // calls where the provider reported a breakdown) and
    // `cache_breakdown_calls` (how many of the run's LLM iterations reported
    // any breakdown) — so "provider reports nothing" never reads as a
    // measured 0% hit rate. Backfills both from the per-call
    // oxloop.usage.captured event ground truth.
    (
        52,
        include_str!("../sql/merges/52_to_53_agent_run_cache_coverage.sql"),
    ),
    // v53 → v54: Canvas panel tabs. One durable row per Canvas surface (a
    // loopback browser view, a generated HTML doc, a workspace-file artifact)
    // so tabs survive restarts and a late-joining client re-lists them from
    // the snapshot route instead of scraping the transcript. Additive and
    // standalone (session FK cascade only); retention (the per-session tab
    // cap) is enforced in the service, not SQL.
    (53, include_str!("../sql/merges/53_to_54_canvas_tabs.sql")),
    // v54 → v55: OxAgent rename — the 21 platform-scoped `oxagent.*` session
    // metadata keys move to `oxagent.*` (target wins on the one real
    // collision, `project_root`; the source is removed either way). The
    // `oxagent.*` prefix stays reserved for eval-scoped keys. The
    // `sessions.hidden` generated column is untouched — its `oxagent.hidden`
    // key never moved.
    (
        54,
        include_str!("../sql/merges/54_to_55_agent_metadata.sql"),
    ),
    // v55 → v56: agent_run_steps storage compaction — the per-iteration
    // payloads (content, reasoning, tool arguments, tool results) were a
    // second full transcript behind the messages table. Existing rows are
    // rewritten to the compact shape the writer now stores: bounded
    // content/reasoning heads, oversized tool arguments and result data
    // replaced with `{storage_elided: <size>}` markers, result outputs keeping
    // a receipt-fidelity head. Every row is preserved; only duplicated bytes
    // are elided.
    (
        55,
        include_str!("../sql/merges/55_to_56_step_storage_compaction.sql"),
    ),
    // v56 → v57: provider custom headers — `headers_json` on
    // `provider_connections` and `provider_profiles`, the per-endpoint
    // `headers` map (routing/attribution headers like `User-Agent` /
    // `X-Title`; auth headers stay harness-managed). Additive columns with the
    // empty-map default; no row is touched.
    (
        56,
        include_str!("../sql/merges/56_to_57_provider_headers.sql"),
    ),
    // v57 → v58: outbound thinking control — `reasoning_effort` +
    // `thinking_style` on both provider tables (connection = per-endpoint
    // default, profile = per-model override). NULL on both means nothing is
    // emitted, so existing rows keep byte-identical request bodies.
    (
        57,
        include_str!("../sql/merges/57_to_58_provider_thinking.sql"),
    ),
    // v58 → v59: Swarm Crews — one `swarm_presets` table (name-unique
    // validated payload JSON; the planner stays live-resolved at launch).
    (58, include_str!("../sql/merges/58_to_59_swarm_presets.sql")),
    // v59 → v60: swarm parallelism metric (F-SWARM-08) — the child's final
    // OxLoop iteration count on `swarm_children` (stamped from the terminal
    // progress event; the token rollup reads it to compute critical path +
    // parallel efficiency). Non-destructive: one nullable column.
    (
        59,
        include_str!("../sql/merges/59_to_60_swarm_child_steps.sql"),
    ),
    // v60 → v61: provider profile name provenance (`display_name_custom`) —
    // a profile keeps the operator's own name only when they wrote one;
    // otherwise the runtime labels it from its model + role. Non-destructive:
    // one column with a default, the stored names stay in place.
    (
        60,
        include_str!("../sql/merges/60_to_61_profile_name_custom.sql"),
    ),
    // v61 → v62: durable thinking audit on `agent_runs` — the effective
    // outbound reasoning effort + wire style each run shipped. Non-destructive:
    // two nullable columns.
    (61, include_str!("../sql/merges/61_to_62_run_thinking.sql")),
    (
        62,
        include_str!("../sql/merges/62_to_63_provider_leak_recovery.sql"),
    ),
    // v63 → v64: session goals (goal mode) — the durable target rows behind
    // the goal lifecycle: one goal per session, an append-only change log,
    // and completion-verifier verdicts. Non-destructive: three new
    // session-scoped tables; existing pinned goals lazily seed a row on
    // first goal-surface touch (no data migration).
    (63, include_str!("../sql/merges/63_to_64_session_goals.sql")),
    // v64 → v65: bounded verifier outage — consecutive_verifier_failures on
    // session_goals, the counter behind the drain's verifier-outage
    // auto-pause. Non-destructive: one added column with a zero default.
    (
        64,
        include_str!("../sql/merges/64_to_65_goal_verifier_bound.sql"),
    ),
    // v65 → v66: archived state on `sessions` — a virtual generated column
    // over the `oxagent.archived` metadata key (the v48 `hidden` pattern), so
    // list views push the archived filter into SQL instead of dropping rows
    // in Rust. Non-destructive: virtual column, no table rewrite.
    (
        65,
        include_str!("../sql/merges/65_to_66_session_archived_column.sql"),
    ),
    // v66 → v67: denormalized `sessions.message_count` — list views derived
    // the count with a correlated COUNT(*) per session (O(rows in session)),
    // a stored column makes the refresh O(sessions). Non-destructive: one
    // added column with a zero default, backfilled from `messages` in the
    // same merge.
    (
        66,
        include_str!("../sql/merges/66_to_67_session_message_count.sql"),
    ),
    // v67 → v68: sweep-predicate indexes — retention and reaper sweeps
    // predicated on columns no index led with, so each pass full-scanned its
    // table while holding a pool connection. Index-only and non-destructive.
    (
        67,
        include_str!("../sql/merges/67_to_68_sweep_predicate_indexes.sql"),
    ),
    // v68 → v69: goal park reasons (why a goal is parked, so the card can
    // explain it and offer an action that works), the per-goal iteration
    // ceiling an operator resume grants, the resume counter, and the
    // verification source that separates a machine verdict from an operator
    // acceptance. Additive columns only.
    (
        68,
        include_str!("../sql/merges/68_to_69_goal_park_reason.sql"),
    ),
    // v69 → v70: the verdict-reject streak — its own counter and park code,
    // so a productive-but-unsatisfiable goal cannot loop unbounded. Rebuilds
    // session_goals to widen the `paused_reason` CHECK with `reject_streak`
    // and add the counter; data-preserving.
    (
        69,
        include_str!("../sql/merges/69_to_70_goal_reject_streak.sql"),
    ),
    // v70 → v71: the window-cycle streak — consecutive `max_iterations`
    // terminal windows, each of which "succeeds", so the failure streak
    // cannot see unbounded window cycling on an unbudgeted goal. Data-
    // preserving rebuild: the paused_reason CHECK gains `window_cycling`.
    (
        70,
        include_str!("../sql/merges/70_to_71_goal_window_cycles.sql"),
    ),
    // v71 → v72: drop the seeded `runtime/process-exec-canonical-inspection`
    // asset row — the `process_exec` description carries the advisory steer,
    // leaving the redirect asset without a runtime consumer.
    (
        71,
        include_str!("../sql/merges/71_to_72_remove_canonical_inspection_asset.sql"),
    ),
    // v72 → v73: the paired-devices registry — per-device credentials minted
    // through the pairing claim, hash-stored, soft-revocable. Additive.
    (72, include_str!("../sql/merges/72_to_73_devices.sql")),
    // v73 → v74: per-profile streaming runaway-output budget — NULL keeps the
    // built-in guard, a value replaces it for that profile (the
    // long-think-model raise case). Additive.
    (
        73,
        include_str!("../sql/merges/73_to_74_profile_stream_output_char_cap.sql"),
    ),
    // v74 → v75: `messages.held` — the loop held this turn (an explicit
    // gate asked the model to finish); the transcript renders a muted held
    // note. Additive, default 0: every pre-v75 row reads as unheld.
    (74, include_str!("../sql/merges/74_to_75_message_held.sql")),
    // v75 → v76: the efficiency + ablation substrate — benchmark cells gain
    // the cache quad (agent_runs semantics: DEFAULT 0 with
    // `cache_breakdown_calls` as the coverage denominator) plus a frozen
    // `estimated_cost_usd`/`pricing_revision`; runs gain a
    // `harness_snapshots` FK (the effective loop config each run executed
    // under); benchmark_runs gain ablation group + arm labels for paired
    // delta statistics. Non-destructive: additive columns + one new table.
    (
        75,
        include_str!("../sql/merges/75_to_76_efficiency_ablation.sql"),
    ),
    // v76 → v77: the event-name read indexes (per-run-start prefix check,
    // decisions audit, reaper probe) and messages_fts coverage restricted to
    // user/assistant rows — both search queries filtered non-chat roles out
    // after the match, so indexing them was pure cost; the merge evicts the
    // already-indexed tool/system entries. Result-identical reads.
    (
        76,
        include_str!("../sql/merges/76_to_77_event_name_indexes.sql"),
    ),
    // v77 → v78: the view-seeded park reason (goal mode). The lazy goal seed
    // rides the goal READ path, so it must never arm the drain: the seed now
    // parks the row (`paused_reason = 'seeded'`) and the card's Resume is the
    // explicit arm. The paused_reason CHECK lives in the table body, so
    // session_goals is rebuilt preserving every row.
    (
        77,
        include_str!("../sql/merges/77_to_78_goal_seeded_park_reason.sql"),
    ),
    // v78 → v79: web-push subscriptions — per-device browser push endpoints
    // (endpoint-keyed, browser encryption secrets, device-deletable). Additive.
    (
        78,
        include_str!("../sql/merges/78_to_79_push_subscriptions.sql"),
    ),
    // v79 → v80: DeepSeek's vendor `max` reasoning tier as a stored level, and
    // the thinking_style CHECK catching up to the enum it lagged (the
    // deepseek_thinking/numeric_effort styles were unpinnable — any insert
    // tripped the constraint). SQLite can't ALTER a CHECK, so both provider
    // tables rebuild in place (rename → create with widened CHECKs → copy
    // rows → drop old → re-create the index); every row survives.
    (
        79,
        include_str!("../sql/merges/79_to_80_provider_thinking_levels.sql"),
    ),
    // v80 → v81: the GLM-5.3 always-on effort dialect (`glm_effort`) joins
    // the pinnable styles. Same shape as v80: SQLite can't ALTER a CHECK, so
    // both provider tables rebuild in place with the widened thinking_style
    // CHECK; every row survives.
    (
        80,
        include_str!("../sql/merges/80_to_81_glm_effort_style.sql"),
    ),
    // v81 → v82: inbox items carry the sending client's channel so a steered
    // or queued message's followup run stays attributed to that client
    // Nullable; NULL falls back to the REST channel at run time.
    (81, include_str!("../sql/merges/81_to_82_inbox_channel.sql")),
    // v82 → v83: per-step stream timing columns on agent_run_steps — five
    // nullable window durations (ms) from the loop's streaming phase clocks
    // (open / first token / decode, split reasoning vs content). Nullable:
    // whole-turn responses have no chunk boundaries and pre-v83 rows predate
    // the measurement. Durations only; readers derive tok/s.
    (
        82,
        include_str!("../sql/merges/82_to_83_run_step_stream_timing.sql"),
    ),
    // v83 → v84: `provider_profiles.stream_stall_seconds` — the per-profile
    // stream-stall budget (seconds). NULL keeps the built-in 600 s watch; a
    // value lets a never-pauses model fail in minutes instead of ten per
    // wedged attempt. Additive, nullable, no CHECK (app-side validation).
    (
        83,
        include_str!("../sql/merges/83_to_84_profile_stream_stall_seconds.sql"),
    ),
    // v84 → v85: `messages.origin` — send provenance for user rows (`continue`
    // = a client-initiated continuation nudge), so a transcript can render the
    // nudge as its own chip instead of a bubble wearing the operator's words.
    // Additive, nullable, no data moves.
    (
        84,
        include_str!("../sql/merges/84_to_85_message_origin.sql"),
    ),
    // v85 → v86: `inbox_items` gains `attempts` + `last_attempt_at`, and its
    // status CHECK admits `failed` — the parked state for a queued message
    // whose retry budget is spent. A table rebuild (the CHECK lives in the
    // definition), data-preserving: existing rows carry 0 attempts.
    (85, include_str!("../sql/merges/85_to_86_inbox_retry.sql")),
    // v86 → v87: `session_goals` gains `auto_resume_count` — how many times
    // the drain auto-resumed the goal from a failure-threshold park
    // (`[goal] auto_resume_max` bounds it, a completed continuation resets
    // it). ADD COLUMN with DEFAULT 0: every existing goal row keeps its
    // state, and operator parks stay parked.
    (
        86,
        include_str!("../sql/merges/86_to_87_goal_auto_resume_count.sql"),
    ),
    // v87 → v88: `provider_profiles.auth_mode` — how the profile
    // authenticates: the API-key default (behavior unchanged) or the
    // ChatGPT-plan subscription route authenticated by the sign-in
    // credential store. ADD COLUMN with a constant default: every existing
    // row reads as the API-key profile it already is.
    (
        87,
        include_str!("../sql/merges/87_to_88_provider_auth_mode.sql"),
    ),
    // v88 → v89: `provider_connections.auth_mode` — the connection-level
    // credential story: the shared API-key default (behavior unchanged) or
    // the ChatGPT-plan sign-in, which makes the connection the credential
    // every profile under it inherits. ADD COLUMN with a constant default:
    // every existing row reads as the API-key connection it already is.
    (
        88,
        include_str!("../sql/merges/88_to_89_connection_auth_mode.sql"),
    ),
    // v89 → v90: session-list read indexes — the archive views filter the
    // virtual hidden/archived columns then order updated_at DESC, id, and
    // the child walk filters parent_session_id then orders created_at, id;
    // each is served by one seek instead of a recency-index scan with
    // per-row filtering (archive views) or a per-read temp sort (child
    // walk). Index-only, no column or row changes.
    (
        89,
        include_str!("../sql/merges/89_to_90_session_slice_indexes.sql"),
    ),
    // v90 → v91: `agent_runs.final_message_id` — the assistant row holding this
    // run's answer, so the transcript hangs a run's cost line under its own
    // turn rather than inferring the pairing from ordering. Additive,
    // nullable, no data moves; a NULL row renders without the line.
    (
        90,
        include_str!("../sql/merges/90_to_91_run_final_message_id.sql"),
    ),
    // v91 → v92: the human-review verdict on a benchmark cell — `review_state`
    // (NULL = machine-scored, 'pending'/'pass'/'fail'), the operator's note, and
    // when they recorded it. Additive and nullable: no row is rewritten, and a
    // benchmark that never opts into `human_review` never writes these columns.
    (
        91,
        include_str!("../sql/merges/91_to_92_benchmark_task_review.sql"),
    ),
    // v92 → v93: `benchmarks.cell_concurrency` — a definition's own cell
    // fan-out, so a multi-task suite states its width once instead of every
    // launch restating it. Additive and nullable: existing rows read NULL,
    // which means "no definition opinion, inherit the gateway setting".
    (
        92,
        include_str!("../sql/merges/92_to_93_benchmark_cell_concurrency.sql"),
    ),
    // v93 → v94: an operator-parked latch on the session work worker. A stop
    // parks the worker so the next pending item and the schedule cadence hold
    // until an explicit arm; default 0 keeps every existing worker un-parked.
    (93, include_str!("../sql/merges/93_to_94_worker_paused.sql")),
    // v94 → v95: an archived latch on a provider profile, so a model the
    // upstream retired stops being offered while its runs, logs, and artifacts
    // keep resolving against the surviving row. Additive and defaulted: every
    // existing profile stays live.
    (
        94,
        include_str!("../sql/merges/94_to_95_provider_archived.sql"),
    ),
    // v95 → v96: the run's final thinking trace rides the receipt, so the
    // benchmark transcript can show what the model thought without joining
    // back to the (hidden) cell session. Additive and nullable: existing
    // receipt rows read as "no trace recorded".
    (
        95,
        include_str!("../sql/merges/95_to_96_receipt_final_reasoning.sql"),
    ),
    // v96 → v97: an optional render check on a benchmark task — the harness
    // runs the artifact in a hermetic headless browser and nudges the agent
    // while nudge budget remains. Nullable: tasks without it run unchanged.
    (
        96,
        include_str!("../sql/merges/96_to_97_benchmark_render_check.sql"),
    ),
    // v97 → v98: drop the single-column parent-session index — v90's wider
    // (parent_session_id, created_at, id) index serves every
    // parent_session_id lookup (seek, ordered, covering; the planner chose
    // the wider index even when both existed), so the prefix was pure
    // duplicate bytes per row. Index-only, no column or row changes.
    (
        97,
        include_str!("../sql/merges/97_to_98_drop_parent_session_id_index.sql"),
    ),
    // v98 → v99: per-task `additional_write_roots_json` — absolute scratch
    // roots a scored cell's sandbox may write beyond its isolated workspace.
    // Default '[]' keeps every existing task exactly as hermetic as before.
    (
        98,
        include_str!("../sql/merges/98_to_99_benchmark_task_write_roots.sql"),
    ),
    // v99 → v100: per-run prompt-section sizes + tool-surface bytes
    // on agent_runs — the durable line items behind "which section is large".
    // Existing rows carry the '[]' / NULL "not measured" state.
    (
        99,
        include_str!("../sql/merges/99_to_100_run_section_sizes.sql"),
    ),
    // v100 → v101: thread recency back on the conversation clock.
    // `sessions.updated_at` is the rail's sort key, so only a message moves it;
    // a metadata write that stamps it collapses the rail onto that write's
    // instant — the startup `last_run_status` backfill does so across every
    // historical session in one pass. Restores a session stamped later than its
    // own newest message to that message's timestamp; sessions with no messages
    // keep their stamp. Lowers only, so a replay is a no-op.
    (
        100,
        include_str!("../sql/merges/100_to_101_session_recency_repair.sql"),
    ),
    // v101 → v102: `swarm_runs.origin` — who owns the row's terminal
    // transition. `launch` rows are finalized only by the gateway's
    // `finalize_swarm_run` (which writes the rollup into `result_json`);
    // `delegated` rows belong to a run that delegated without a launch (a chat
    // turn's wave, a benchmark cell) and may be settled by that run. Existing
    // rows take the conservative `launch` default.
    (
        101,
        include_str!("../sql/merges/101_to_102_swarm_run_origin.sql"),
    ),
    (
        102,
        include_str!("../sql/merges/102_to_103_turn_text_caps.sql"),
    ),
    // v103 → v104: the OpenAI Responses dialect (`responses_effort`) joins
    // the pinnable thinking styles. Same shape as v80/v81: SQLite can't ALTER
    // a CHECK, so both provider tables rebuild in place with the widened
    // thinking_style CHECK; every row survives.
    (
        103,
        include_str!("../sql/merges/103_to_104_responses_effort_style.sql"),
    ),
    // v104 → v105: remember which built-in benchmark templates this profile
    // has already seen, so updates install new suites without restoring ones
    // the operator deleted.
    (
        104,
        include_str!("../sql/merges/104_to_105_benchmark_template_installs.sql"),
    ),
    // v105 → v106: a child's terminal status is the orchestrator's phase, and
    // `max_iterations` / `cancelled` were missing from the CHECK — the sink's
    // terminal persist failed the constraint and the row stayed `started`.
    // SQLite can't ALTER a CHECK, so the table rebuilds in place with the
    // widened CHECK; every row survives.
    (
        105,
        include_str!("../sql/merges/105_to_106_swarm_child_status.sql"),
    ),
    // v106 → v107: keep retired transports disabled until explicitly replaced.
    (
        106,
        include_str!("../sql/merges/106_to_107_drop_messages_wire.sql"),
    ),
];

/// Open a fresh one-shot connection with the standard PRAGMA batch applied.
///
/// Production code borrows from the pool via [`SqliteMemoryStore::conn`]; this
/// helper remains only for tests that assert against a standalone connection.
#[cfg(test)]
pub(crate) fn open_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).map_err(sqlite_err)?;
    conn.execute_batch(&sql("open_connection_pragmas", &[]))
        .map_err(sqlite_err)?;
    Ok(conn)
}

pub(crate) fn initialize_schema(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL).map_err(sqlite_err)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn drop_agent_usage_audit_columns(conn: &Connection) {
    // Simulates a pre-audit-columns database so the migration chain's
    // column-adding entries replay. `raw_usage_json` is gone from the fresh
    // v48 schema (dropped by the v47→v48 merge), so each drop is
    // existence-checked rather than unconditional.
    for (table, column) in [
        ("agent_compressed_summaries", "reason"),
        ("agent_runs", "reported_reasoning_tokens"),
        ("agent_runs", "reasoning_tokens_complete"),
        ("agent_runs", "estimated_reasoning_tokens"),
        ("agent_runs", "usage_source"),
        ("agent_runs", "provider_attempts"),
        ("agent_runs", "provider_retry_count"),
        ("agent_runs", "provider_attempts_complete"),
        ("agent_run_steps", "reasoning_tokens"),
        ("agent_run_steps", "reasoning_tokens_estimate"),
        ("agent_run_steps", "usage_source"),
        ("agent_run_steps", "provider_attempts"),
        ("agent_run_steps", "raw_usage_json"),
    ] {
        let exists: i64 = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_xinfo('{table}') WHERE name = '{column}'"
                ),
                [],
                |row| row.get(0),
            )
            .unwrap();
        if exists == 1 {
            conn.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column};"))
                .unwrap();
        }
    }
}

/// Seed the built-in prompt assets into the durable catalog. Built-in
/// assets are refreshed from their repository Markdown source at every store
/// initialization; user assets use the same table but are never marked
/// built-in.
pub(crate) fn import_builtin_prompt_assets(conn: &Connection) -> Result<()> {
    let statement = sql("upsert_prompt_asset", &[]);
    for asset in crate::prompt_assets::BUILTIN_PROMPT_ASSETS {
        conn.execute(
            &statement,
            params![
                asset.id,
                asset.kind,
                asset.name,
                asset.description,
                asset.body,
                asset.source_path,
                1_i64,
                timestamp_string(&chrono::Utc::now()),
            ],
        )
        .map_err(sqlite_err)?;
    }
    Ok(())
}

pub(crate) fn import_builtin_recovery_profiles(conn: &Connection) -> Result<()> {
    let statement = sql("upsert_recovery_profile", &[]);
    for profile in crate::recovery_profiles::builtin_recovery_profiles()
        .map_err(|error| Error::Memory(format!("invalid built-in recovery profile: {error}")))?
    {
        profile.validate().map_err(|error| {
            Error::Memory(format!("invalid built-in recovery profile: {error}"))
        })?;
        let routes_json = serde_json::to_string(&profile.routes)
            .map_err(|error| Error::Memory(format!("serialize recovery profile: {error}")))?;
        conn.execute(
            &statement,
            rusqlite::named_params! {
                ":id": profile.id,
                ":display_name": profile.display_name,
                ":description": profile.description,
                ":routes_json": routes_json,
                ":source_path": profile.source_path,
                ":built_in": 1_i64,
                ":updated_at": timestamp_string(&chrono::Utc::now()),
            },
        )
        .map_err(sqlite_err)?;
    }
    conn.execute(
        "INSERT INTO recovery_settings (id, active_profile_id) VALUES (1, 'daily-driver') ON CONFLICT(id) DO NOTHING",
        [],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// Run `PRAGMA optimize`. Cheap and idempotent: SQLite inspects recent query
/// load and, if warranted, registers a short-lived ANALYZE so the planner picks
/// better indexes for subsequent reads. Recommended to run once per connection
/// open; here it runs once per `initialize()` (process boot).
pub(crate) fn optimize_database(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA optimize;").map_err(sqlite_err)?;
    Ok(())
}

/// The forward migration registered for `from`, if any.
pub(crate) fn schema_merge_for(from: i64) -> Option<&'static str> {
    SCHEMA_MERGES
        .iter()
        .find(|(f, _)| *f == from)
        .map(|(_, sql)| *sql)
}

/// Apply one in-place migration, advancing `from` → `to` and stamping the new
/// version. Runs with foreign keys disabled: `PRAGMA foreign_keys` is a no-op
/// inside a transaction, so it must be set before BEGIN, and table-recreating
/// migrations (rename → create → copy → drop) need it to avoid FK errors while
/// child references are temporarily dangling.
/// One `;`-terminated statement from a merge string. `span` covers the
/// statement's original bytes (comments included, terminator excluded) so
/// kept statements re-join verbatim; `code` is the comment-stripped text used
/// for classification.
struct MergeStatement {
    span: std::ops::Range<usize>,
    code: String,
}

/// Split a merge string into statements on `;` occurrences that are outside
/// line/block comments and quoted strings — a `;` inside either must not
/// terminate a statement.
fn split_merge_statements(merge_sql: &str) -> Vec<MergeStatement> {
    let bytes = merge_sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut code: Vec<u8> = Vec::new();
    let mut i = 0usize;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if line_comment {
            if b == b'\n' {
                line_comment = false;
                code.push(b'\n');
            }
        } else if block_comment {
            if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                block_comment = false;
                i += 1;
            }
        } else if let Some(q) = quote {
            code.push(b);
            if b == q {
                quote = None;
            }
        } else if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            line_comment = true;
            i += 1;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            block_comment = true;
            i += 1;
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
            code.push(b);
        } else if b == b';' {
            statements.push(MergeStatement {
                span: start..i,
                code: String::from_utf8_lossy(&code).into_owned(),
            });
            start = i + 1;
            code.clear();
        } else {
            code.push(b);
        }
        i += 1;
    }
    if start < bytes.len() {
        statements.push(MergeStatement {
            span: start..bytes.len(),
            code: String::from_utf8_lossy(&code).into_owned(),
        });
    }
    statements
}

/// `ALTER TABLE … DROP COLUMN` / `ADD COLUMN` statements whose target column
/// is already in the desired state are skipped: dropping an absent column or
/// adding a present one reaches the same end state, so the migration chain
/// replays idempotently on partially-diverged shapes (the test suite's
/// fresh-schema simulations) instead of aborting. Real databases carry the
/// exact pre-merge shape, so the statements still execute there. Kept
/// statements re-join byte-for-byte, so a merge with comments or embedded
/// semicolons is never rewritten beyond the skipped statements.
fn tolerant_merge_sql(conn: &Connection, merge_sql: &str) -> String {
    let mut out = String::new();
    for statement in split_merge_statements(merge_sql) {
        let tokens: Vec<&str> = statement.code.split_whitespace().collect();
        if tokens.len() >= 6
            && tokens[0].eq_ignore_ascii_case("alter")
            && tokens[1].eq_ignore_ascii_case("table")
            && tokens[4].eq_ignore_ascii_case("column")
        {
            let (table, column) = (tokens[2], tokens[5]);
            // `pragma_table_xinfo` (not `table_info`): generated columns are
            // invisible to `table_info`, and a presence check that cannot see
            // them would re-ADD an existing generated column.
            let present = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_xinfo('{table}') WHERE name = '{column}'"
                ),
                [],
                |row| row.get::<_, i64>(0),
            );
            let skip = match tokens[3].to_ascii_lowercase().as_str() {
                // DROP of an absent column, or ADD of a present one, is a
                // no-op — skip instead of erroring.
                "drop" => present == Ok(0),
                "add" => present == Ok(1),
                _ => false,
            };
            if skip {
                continue;
            }
        }
        out.push_str(&merge_sql[statement.span]);
        out.push(';');
    }
    out
}

pub(crate) fn apply_merge(
    conn: &mut Connection,
    from: i64,
    to: i64,
    merge_sql: &str,
) -> Result<()> {
    debug_assert!(to == from + 1 && to <= SQLITE_SCHEMA_VERSION);
    conn.execute_batch("PRAGMA foreign_keys = OFF")
        .map_err(sqlite_err)?;
    let merge_sql = tolerant_merge_sql(conn, merge_sql);
    let tx = conn.transaction().map_err(sqlite_err)?;
    let result = tx.execute_batch(&merge_sql).and_then(|_| {
        tx.execute(&sql("insert_schema_migration", &[]), params![to])?;
        Ok(())
    });
    if let Err(e) = result {
        tx.rollback().ok();
        conn.execute_batch("PRAGMA foreign_keys = ON").ok();
        return Err(sqlite_err(e));
    }
    tx.commit().map_err(sqlite_err)?;
    conn.execute_batch("PRAGMA foreign_keys = ON")
        .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn current_schema_version(conn: &Connection) -> Result<i64> {
    let exists: Option<String> = conn
        .query_row(&sql("schema_migrations_table_exists", &[]), [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sqlite_err)?;
    if exists.is_none() {
        // OxAgent stamps `schema_migrations` (not `PRAGMA user_version`), but a
        // database created by a tool that follows the SQLite convention (only
        // `user_version`) would otherwise be misread as v0 and rebuilt —
        // discarding its data. Fall back to `user_version` when it is non-zero;
        // the migration chain (or the backup-and-rebuild path) then handles it
        // exactly like a table-stamped database.
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        return Ok(user_version);
    }

    conn.query_row(&sql("current_schema_version", &[]), [], |row| row.get(0))
        .map_err(sqlite_err)
}

pub(crate) fn provider_profiles_has_prompt_ids(conn: &Connection) -> Result<bool> {
    let mut statement = conn
        .prepare("PRAGMA table_info(provider_profiles)")
        .map_err(sqlite_err)?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(sqlite_err)?;
    for column in columns {
        if column.map_err(sqlite_err)? == "system_prompt_ids_json" {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn has_any_tables(conn: &Connection) -> Result<bool> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_err)?;
    Ok(count > 0)
}

pub(crate) fn schema_upgrade_error(
    version: i64,
    path: &Path,
    reason: &str,
) -> shared::error::Error {
    shared::error::Error::Memory(format!(
        "Cannot upgrade database '{}' from schema version {version} to {}: {reason}. \
        Keep the database intact and use a release that provides the required merge scripts.",
        path.display(),
        SQLITE_SCHEMA_VERSION,
    ))
}
