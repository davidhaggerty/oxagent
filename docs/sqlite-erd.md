# SQLite Schema — ERD

Authoritative schema: [`crates/memory/migrations/schema.sql`](../crates/memory/migrations/schema.sql) (version **106**, tracked by `SQLITE_SCHEMA_VERSION` in `crates/memory/src/sqlite/migrations.rs`).

The data model contains **50 tables** — 49 relational tables plus the `messages_fts` FTS5 virtual table (an external-content search mirror over `messages.content`, not an independent store). They organize into ten runtime subsystems, primarily rooted on `sessions` (per-session runtime), `benchmarks` (the evaluation catalog), or `provider_connections` (reusable endpoint/key identity). Runtime children remain connected to their root through foreign keys; standalone operator-content tables (`prompt_assets`, `prompt_drafts`, `skill_overrides`, `recovery_profiles`, `harness_snapshots`, `benchmark_template_installs`, `swarm_presets`, `devices`, `push_subscriptions`) and the `schema_migrations` bookkeeping row have no parent. Most ownership edges cascade on delete, while optional audit links use `SET NULL` where the child must survive.

## Subsystem map

| Subsystem | Root | Holds |
|---|---|---|
| **Sessions & messaging** | `sessions` | conversation history, per-message/session feedback, compaction checkpoints, wave-note trail, canvas tabs, FTS index |
| **Session work state** | `sessions` | worker loop state, checklist, inbox, guidance, schedules |
| **Agent runs & audit** | `agent_runs` (← `sessions`) | per-iteration steps, events, command approvals, summaries |
| **Flight Recorder** | `agent_flight_receipts` (← `sessions`) | tool calls, approvals, verifications, files, events, skills |
| **Grug Swarm** | `swarm_runs` (← `sessions`) | waves and delegated children |
| **Brain Router** | `router_runs` (← `sessions`) | Auto-mode routing decisions |
| **Benchmarks** | `benchmarks` | tasks, runs, task-runs, scorecards, leases, installed-template receipts |
| **Provider configuration** | `provider_connections` | reusable endpoint/key connections and model profiles |
| **Recovery policy** | `recovery_profiles` | per-event recovery routes + the active-profile setting |
| **Global content & overrides** | *(standalone)* | prompt assets, prompt drafts, skill enable/disable |

`benchmark_task_runs` is the join that ties the benchmark catalog to agent execution: it references `benchmark_runs`, `benchmark_tasks`, **and** `agent_flight_receipts` — so a task run is provably traceable from definition → run → per-agent receipt. The receipt edge is `ON DELETE SET NULL`: flight-receipt retention prunes old receipts without erasing benchmark history.

## Full ERD

The diagram shows **only primary and foreign keys** — the columns that define ownership and joins. Full column lists live in `schema.sql`; a per-table column count is in the [table below](#table-sizes).

```mermaid
erDiagram
    sessions ||--o{ messages : "history"
    sessions ||--o| session_worker_state : "worker"
    sessions ||--o{ checklist_items : "checklist"
    sessions ||--o{ inbox_items : "inbox"
    sessions ||--o{ session_guidance : "guidance"
    sessions ||--o{ scheduled_tasks : "schedules"
    sessions ||--o{ agent_runs : "runs"
    sessions ||--o{ agent_flight_receipts : "receipts"
    sessions ||--o{ context_checkpoints : "compaction"
    sessions ||--o{ swarm_wave_notes : "wave notes"
    sessions ||--o{ session_feedback : "feedback"
    sessions ||--o| session_goals : "goal"
    sessions ||--o{ session_goal_events : "goal log"
    sessions ||--o{ session_goal_verifications : "goal verdicts"
    sessions ||--o{ canvas_tabs : "canvas"

    messages ||--o{ message_feedback : "rated"
    agent_runs ||--o{ agent_run_steps : "iterations"
    agent_runs ||--o{ agent_run_events : "telemetry"
    agent_runs ||--o{ agent_command_approvals : "approvals"
    agent_runs ||--o{ agent_compressed_summaries : "summaries"
    agent_runs }o--o| harness_snapshots : "harness config"

    agent_flight_receipts ||--o{ agent_flight_tool_calls : "tool_calls"
    agent_flight_receipts ||--o{ agent_flight_command_approvals : "approvals"
    agent_flight_receipts ||--o{ agent_flight_verifications : "verifications"
    agent_flight_receipts ||--o{ agent_flight_files : "files"
    agent_flight_receipts ||--o{ agent_flight_events : "events"
    agent_flight_receipts ||--o{ agent_flight_skills : "skills"

    benchmarks ||--o{ benchmark_tasks : "tasks"
    benchmarks ||--o{ benchmark_runs : "runs"
    benchmark_runs ||--o| benchmark_run_leases : "active lease"
    benchmark_runs ||--o{ benchmark_scorecards : "scorecards"
    benchmark_runs ||--o{ benchmark_task_runs : "task_runs"
    benchmark_tasks ||--o{ benchmark_task_runs : "executions"
    agent_flight_receipts ||--o{ benchmark_task_runs : "audits"

    provider_connections ||--o{ provider_profiles : "hosts models"

    sessions ||--o{ swarm_runs : "waves"
    swarm_runs ||--o{ swarm_children : "children"
    sessions ||--o{ router_runs : "routing decisions"
    recovery_settings }o--|| recovery_profiles : "active profile"

    sessions {
        TEXT id PK
        TEXT parent_session_id
        INTEGER wave_index
    }
    messages {
        INTEGER id PK
        TEXT session_id FK
    }
    session_worker_state {
        TEXT session_id PK, FK
    }
    checklist_items {
        TEXT id PK
        TEXT session_id FK
    }
    inbox_items {
        TEXT id PK
        TEXT session_id FK
    }
    session_guidance {
        TEXT id PK
        TEXT session_id FK
    }
    scheduled_tasks {
        TEXT id PK
        TEXT session_id FK
    }
    message_feedback {
        TEXT session_id PK, FK
        INTEGER message_id PK, FK
    }
    session_feedback {
        TEXT id PK
        TEXT session_id FK
    }
    context_checkpoints {
        TEXT checkpoint_id PK
        TEXT session_id FK
    }
    swarm_wave_notes {
        INTEGER id PK
        TEXT session_id FK
    }
    session_goals {
        TEXT session_id PK, FK
    }
    session_goal_events {
        INTEGER id PK
        TEXT session_id FK
    }
    session_goal_verifications {
        TEXT id PK
        TEXT session_id FK
    }

    agent_runs {
        TEXT run_id PK
        TEXT session_id FK
    }
    agent_run_steps {
        TEXT run_id PK, FK
        INTEGER iteration PK
    }
    agent_run_events {
        TEXT event_id PK
        TEXT run_id FK
        TEXT session_id FK
    }
    agent_command_approvals {
        TEXT id PK
        TEXT session_id FK
        TEXT run_id FK
    }
    agent_compressed_summaries {
        TEXT summary_id PK
        TEXT session_id FK
    }

    agent_flight_receipts {
        TEXT receipt_id PK
        TEXT session_id FK
    }
    agent_flight_tool_calls {
        TEXT receipt_id PK, FK
        INTEGER ordinal PK
    }
    agent_flight_command_approvals {
        TEXT receipt_id PK, FK
        INTEGER approval_id PK
    }
    agent_flight_verifications {
        TEXT receipt_id PK, FK
        INTEGER ordinal PK
    }
    agent_flight_files {
        TEXT receipt_id PK, FK
        INTEGER ordinal PK
    }
    agent_flight_events {
        TEXT receipt_id PK, FK
        INTEGER ordinal PK
    }
    agent_flight_skills {
        TEXT receipt_id PK, FK
        INTEGER ordinal PK
    }

    benchmarks {
        TEXT benchmark_id PK
    }
    benchmark_tasks {
        TEXT task_id PK
        TEXT benchmark_id FK
    }
    benchmark_runs {
        TEXT run_id PK
        TEXT benchmark_id FK
    }
    benchmark_task_runs {
        TEXT task_run_id PK
        TEXT run_id FK
        TEXT task_id FK
        TEXT receipt_id FK
    }
    benchmark_scorecards {
        TEXT scorecard_id PK
        TEXT run_id FK
    }
    benchmark_run_leases {
        TEXT run_id PK, FK
    }

    provider_connections {
        TEXT id PK
    }
    provider_profiles {
        TEXT id PK
        TEXT connection_id FK
    }

    swarm_runs {
        TEXT run_id PK
        TEXT session_id FK
    }
    swarm_children {
        TEXT run_id PK, FK
        INTEGER child_index PK
        TEXT child_session_id
    }

    router_runs {
        TEXT run_id PK
        TEXT session_id FK
    }

    recovery_profiles {
        TEXT id PK
    }
    recovery_settings {
        TEXT id PK
        TEXT active_profile_id FK
    }

    prompt_assets {
        TEXT id PK
    }
    prompt_drafts {
        TEXT id PK
    }
    skill_overrides {
        TEXT scope PK
        TEXT name PK
    }
    harness_snapshots {
        INTEGER snapshot_id PK
    }
    benchmark_template_installs {
        TEXT template_id PK
    }
    canvas_tabs {
        TEXT id PK
        TEXT session_id FK
    }
    swarm_presets {
        TEXT id PK
    }
    devices {
        TEXT device_id PK
    }
    push_subscriptions {
        TEXT endpoint PK
        TEXT device_id
    }
```

### Search index: `messages_fts`

`messages_fts` is a **FTS5 virtual table** with `content='messages'`, `content_rowid='id'`, trigram tokenization — an external-content mirror of `messages.content`, restricted (v77) to `role IN ('user', 'assistant')` rows: both search consumers filter non-chat roles out after the match, so the triggers only index chat content. It holds no rows of its own authority; three triggers (`messages_fts_insert` / `_update` / `_delete`) keep it synchronized with the `messages` table, so it never appears as an entity with ownership edges. It backs `search_messages` / `search_messages_ranked`.

### On the redundant `session_id` columns

Several run-scoped tables carry both `session_id` and `run_id` even though `run_id → session_id` is deterministic. That's deliberate, not modeling drift:

- **`agent_run_events`, `agent_command_approvals`** — `session_id` is denormalized for query convenience (list "all events for a session" without a join). Both FKs are `ON DELETE CASCADE`, so it's read-time redundancy, not an integrity risk.

(`agent_compressed_summaries` carried a third variant until v48 — a nullable `run_id` with `ON DELETE SET NULL` — but the column was never written and was dropped in the 2026-08 dead-schema prune; `session_id` is the table's sole anchor.)

Two near-misses that are *not* denormalization: `swarm_children.child_session_id` points at each child's own session row but carries **no foreign-key constraint** on purpose — child-session cleanup must never block or erase the wave record; and `sessions.parent_session_id` (swarm/consult lineage) is likewise plain metadata, not an enforced self-reference.

The previous diagram drew a `sessions` edge for every one of these, which produced the hairball. The redrawn one shows only the ownership spine: `sessions → agent_runs`, and the run-scoped tables hang off `agent_runs`. The `session_id` FKs are still declared in the entity boxes above so the full FK truth is on the page, just not all drawn as edges.

## Table sizes

Column count per table (data columns only — excludes `PRIMARY KEY`/`FOREIGN KEY`/`UNIQUE`/`CHECK` table clauses). For the full definition of each column, see `schema.sql`.

| Table | Cols | Notes |
|---|---:|---|
| `sessions` | 9 | root: per-session runtime; `hidden` (v48) and `archived` (v66) are virtual generated columns over metadata keys and store nothing, while `message_count` (v67) is a real denormalized column; `parent_session_id`/`wave_index` carry swarm/consult lineage (no FK) |
| `messages` | 14 | ordered by `id`; nullable `model`, `reasoning_content`, `reasoning_ms` attribute assistant turns; `held` (v75) marks a turn the loop held; `origin` (v85) marks a client continuation nudge |
| `message_feedback` | 6 | composite PK `(session_id, message_id)`; both FKs cascade |
| `session_feedback` | 4 | durable operator feedback, no model turn |
| `context_checkpoints` | 9 | durable compaction cursor per session |
| `session_worker_state` | 10 | 1:1 with `sessions` |
| `checklist_items` | 9 | |
| `inbox_items` | 10 | |
| `session_guidance` | 7 | task-scoped durable context |
| `canvas_tabs` | 9 | durable Canvas panel tabs; session FK cascades (v54) |
| `scheduled_tasks` | 12 | |
| `agent_runs` | 36 | incl. cache-hit accounting (v39+) and route context (`thread_id`, `route_mode`, `requested_agent`, `selected_agent`) |
| `agent_run_steps` | 21 | composite PK `(run_id, iteration)` |
| `agent_run_events` | 8 | denormalized `session_id` |
| `agent_command_approvals` | 12 | denormalized `session_id`; `arguments_json` carries the raw tool-call payload for file-write approvals |
| `agent_compressed_summaries` | 7 | session-anchored compaction audit; `reason` classifies the trigger (v36); v48 dropped the never-written `run_id` |
| `harness_snapshots` | 6 | one row per distinct loop-shaping harness config; runs reference it for ablations |
| `agent_flight_receipts` | 38 | one of the widest relational tables (tied with `provider_profiles`) |
| `agent_flight_tool_calls` | 9 | composite PK `(receipt_id, ordinal)` |
| `agent_flight_command_approvals` | 9 | composite PK `(receipt_id, approval_id)` |
| `agent_flight_verifications` | 7 | composite PK `(receipt_id, ordinal)` |
| `agent_flight_files` | 4 | composite PK `(receipt_id, ordinal)` |
| `agent_flight_events` | 8 | composite PK `(receipt_id, ordinal)` |
| `agent_flight_skills` | 6 | composite PK `(receipt_id, ordinal)` |
| `benchmarks` | 7 | root: evaluation catalog |
| `benchmark_template_installs` | 2 | tracked installed built-in templates (v105); a deleted template stays deleted |
| `benchmark_tasks` | 25 | includes attachments, image-turn tool policy, `harness_features_json` (v41) |
| `benchmark_runs` | 16 | optional operator `label`; `definition_version` pins what a rerun requires (v42) |
| `benchmark_task_runs` | 35 | join table: catalog ↔ execution |
| `benchmark_scorecards` | 7 | `UNIQUE(run_id, format)` |
| `benchmark_run_leases` | 4 | cross-process concurrency coordination |
| `provider_connections` | 16 | reusable endpoint, transport, and API-key reference |
| `provider_profiles` | 38 | model-level behavior; optional connection reference (`SET NULL`) |
| `swarm_runs` | 11 | one Big-Brain wave per row |
| `swarm_children` | 13 | composite PK `(run_id, child_index)`; artifact/integration lifecycle |
| `swarm_presets` | 5 | named saved Crew launch presets (`payload_json`) |
| `router_runs` | 16 | Auto-mode decision + chosen-brain run accounting |
| `recovery_profiles` | 8 | `routes_json` covers all 11 recovery events |
| `recovery_settings` | 3 | single-row pointer to the active profile (`SET NULL`) |
| `prompt_assets` | 9 | seeded system-prompt catalog bodies |
| `prompt_drafts` | 6 | global composer snippets; `tags_json` reserved for grouping |
| `skill_overrides` | 4 | composite PK `(scope, name)`; absent row ⇒ enabled |
| `swarm_wave_notes` | 7 | durable per-session wave-note trail kept at drain (v50) |
| `session_goals` | 23 | one durable session goal per session (PK on `session_id`): objective + title + lifecycle status + budgets/usage/iteration + run watermarks + verifier-failure streak (v64, v65) |
| `session_goal_events` | 5 | append-only goal change log: set / status_updated / cleared / usage_accounted / run_started / run_finished / verification / auto_paused (v64) |
| `session_goal_verifications` | 9 | completion-verifier verdicts `{passed, reason, next_action}` per goal iteration (v64) |
| `devices` | 7 | paired browser devices; hashed credential, revocation stamp |
| `push_subscriptions` | 7 | web-push endpoints (device-tied when not a master-token client) |
| `messages_fts` | — | FTS5 virtual table: external-content mirror of `messages.content` (trigram, chat roles only since v77), trigger-synced |
| `schema_migrations` | 2 | bookkeeping |

## Removed subsystems

- **`facts` + `facts_fts` + triggers** — the freeform durable-memory subsystem. Removed entirely in v15: tables, FTS5 mirror, `Memory::add_fact`/`facts()`/`search_facts`, the `Fact` struct, the worker's "always_on" fact writes, and the `Facts:` slice of the session brief. The durable-context capability it provided is covered by `session_guidance`, which is task-scoped and has REST CRUD. Recoverable from git if a deliberate memory feature is wanted later.
- **`messages.ordinal`** + `idx_messages_session_ordinal` + `next_append_ordinal`/`next_prepend_ordinal` helpers — message order within a session is now `ORDER BY id` (the AUTOINCREMENT primary key, globally monotonic and unique per session). The negative-ordinal prepend path (`Memory::prepend_message`) was also removed as dead surface.
- **`lessons` + `improvement_proposals` + `agent_runs.prompt_lessons_json`** — the self-improvement subsystem (the agent reflecting on its own trajectories and writing lessons to disk, then injecting them into future prompts). Removed in v24: the two catalog tables, the per-run column, `[self_improvement]` config, `agent::runner::derive_lessons`/`persist_self_improvement`/`load_prompt_lessons`, the `ImprovementLesson` type, and the `/api/v1/sessions/:id/improvement-proposals` routes. Sessions, messages, benchmarks, and the rest of `agent_runs` survive — only the self-improvement data was dropped.
