# Feature Toggles

One knob per feature. A feature is toggled **in its own config section**
(`[consult] enabled`, `[brain_router] enabled`, `[agent.loop] auto_lint`, …).
`[features]` holds only the handful of features with no section home of their
own.

This is the end-state of the simplification pass: the former double-gate
(`[features] X` AND `[section] enabled`) collapsed to the section key. Two
knobs for one off-switch was config clutter and a support burden ("I disabled
it, why is the tool still registered?" — because the wrong one was flipped).
Configs carrying a retired `[features]` key do **not** fail at load: the loader
lifts every key registered in `RETIRED_CONFIG_KEYS` out of the document before
strict deserialization, warns, and leaves the file untouched (`config migrate`
parks it under `[legacy]`). `deny_unknown_fields` catches only a key that is in
neither the schema nor that registry — a genuine typo.

```toml
[features]
slash_commands = false  # strip the whole /command surface

[consult]
enabled = false         # the single Consult off-switch

[agent.loop]
auto_lint = false       # the single auto-lint off-switch
```

## `[features]` — the sectionless flags

| Key | Default | Surface | Gate points |
|---|---|---|---|
| `slash_commands` | true | Whole slash surface (`/help /goal /plan /status /compact /clear /undo /diff /init /model /skill /create-skill /stats /consult /feedback /benchmark-mode /auto-pick-model-for-turn`) | `runtime::slash::dispatch_slash_command` — early "disabled" reply |
| `session_stats` | true | `/stats`, `GET /sessions/:id/stats`, `sessions stats` | `runtime::slash` `/stats` arm; `gateway::http::session_api` stats endpoint → 404 |
| `skills` | true | Agent Skills — bundled + user + workspace discovery, `skill_load`, `/skill` | `runtime::facade::resolve_skill_roots` (disables `skill_load`, skips root resolution); `runtime::slash` `/skill` arm (keyword injection additionally honors `[agent.loop] trigger_skills`) |
| `question` | true | `question` tool (clarifying ask routed through the approval broker) | `runtime::facade::build_generation` — `question_tools()` registration |

## Section toggles (the collapsed double-gates)

| Feature | The one knob | Gate points |
|---|---|---|
| Grug Swarm | `[swarm] enabled` (default true) | `runtime::facade::build_generation` — `swarm_tools()` registration + `SwarmFactory` binding; `SwarmFactory::for_run` returns `None`; `gateway::http::swarm_routes` settings GET/PATCH → 404 |
| Swarm sibling communication (wave channel) | `[swarm] child_channel` (default true) | `runtime::facade::build_generation` — the `swarm_channel` registration arm of `swarm_tools(child_channel)`; orchestrator creates the wave board only when the launch context carries it; children's scoped allowlists append it conditionally |
| MCP (Model Context Protocol) | `[mcp] enabled` (default **false**) | `runtime::facade::build_generation` — `spawn_best_effort` + `mcp__*` registration; catalog read still serves disarmed; scored runs force the section off |
| Consult | `[consult] enabled` (default **false** — opt-in) | `runtime::facade::build_generation` — `consult_tools()` registration + `Broker` construction (also requires a Big+Small pair); `GET/PATCH /api/v1/consult-settings` stays answerable while off so the Settings → Advanced switch can turn it back on |
| Brain Router (Auto) | `[brain_router] enabled` | `runtime::facade::build_generation` — engine construction; `gateway::http::router_api` settings GET/PATCH → 404; the default-chat `auto` heuristic folds into the same key |
| Benchmark Query | `[benchmark_query] enabled` | `runtime::facade::build_generation` — registration + broker |
| Benchmark Control | `[benchmark_control] enabled` | `runtime::facade::build_generation` — registration + broker |
| web_search | `[web_search] enabled` | `runtime::facade::build_generation` — `web_search_tools()` registration |
| Checkpoints | `[agent.loop] checkpoint_tools` | tool registration; `agent::runner` auto-snapshot hook; `runtime::slash` `/undo`+`/diff` arms; `gateway::http::session_api` checkpoints GET/restore → 404 |
| Project memory | `[agent.loop] project_memory` | tool registration; `agent::runner::build_context` injection; `gateway::http::session_api` memory GET/PUT/DELETE → 404 |
| Repository map | `[agent.loop] repo_map` | `agent::runner::build_context` |
| Auto-lint | `[agent.loop] auto_lint` | `tools::builtin::lint::lint_changed_files` |
| Post-run hook | `[agent.loop] post_run_hook` (an operator-authored shell command string; unset = off) | `tools::builtin::post_run` |
| `recall_sessions` | `[agent.loop] recall_tool` | `runtime::facade::build_generation` |
| `summarize_paths` | `[agent.loop] summarize_tool` | `runtime::facade::build_generation` |
| Canvas panel + tool | `[canvas] enabled` AND `[agent.loop] canvas_tool` | `runtime::facade::build_generation` — `canvas_tools()` registration; `gateway::http::canvas` routes (snapshot/push/clear keep serving reads of existing rows, push → 4xx via config) |

## Semantics

- **Defaults preserve behavior.** Every retained default matches the
  pre-toggle behavior: an absent `[features]` section yields every
  default, so existing configs keep today's behavior without an edit.
- **Unknown keys are rejected; retired keys are tolerated with a warning.**
  A key that is in neither the schema nor `RETIRED_CONFIG_KEYS` (a typo) fails
  config validation. A registered retired key — the retired `[features]` flags
  among them — loads with a warning and is ignored, so an old config keeps
  booting; `config migrate` parks it under `[legacy]`.
- **Application timing.** Toggles are read at generation build (startup **and**
  config reload), so a flip takes effect for the next run. Registration-level
  gates (tools, brokers) apply to runs started after the reload; dispatch-level
  gates (slash commands, HTTP 404s) apply immediately.
- **Disabled surfaces are explicit.** A disabled tool is simply absent from
  the model's catalog. A disabled slash command replies "disabled" instead of
  forwarding `/foo` to the model. Disabled HTTP surfaces return `404` naming
  the toggle (distinct from a missing-resource 404).
- **Startup recovery stays unconditional.** The recovery sweep (`runtime::recovery`)
  prunes orphaned swarm worktrees and marks interrupted runs regardless of the
  toggles — cleanup of *leftover state* is always safe and desirable.

## Adding a toggle

- **Feature with a config section:** gate it at the section's existing wiring
  point (`runtime::facade::build_generation` for registration-level,
  `agent::runner::build_context` for context-build, the handler for dispatch
  surfaces).
- **Feature with no section home:** add one entry to the canonical list in
  `crates/shared/src/features.rs` (the `feature_flags!` invocation):
  `name = <default>;` — the macro generates the struct field, the serde
  default, the `Default` impl, and the `ALL` introspection table. Then gate
  the feature where it's wired.

## Observability

- `GET /api/v1/info` returns the resolved flags as `feature_flags` (the static
  capability flags under `features` are unchanged).
- `oxagent config show` prints the sections; `oxagent config set` operates on
  them like any other key.

## Migration notes (the collapse)

Retired `[features]` keys and their single remaining knobs:

| Retired key | Use instead |
|---|---|
| `features.swarm` | `[swarm] enabled` |
| `features.consult` | `[consult] enabled` |
| `features.brain_router` | `[brain_router] enabled` |
| `features.benchmark_query` | `[benchmark_query] enabled` |
| `features.benchmark_control` | `[benchmark_control] enabled` |
| `features.web_search` | `[web_search] enabled` |
| `features.checkpoints` | `[agent.loop] checkpoint_tools` |
| `features.project_memory` | `[agent.loop] project_memory` |
| `features.repo_map` | `[agent.loop] repo_map` |
| `features.auto_lint` | `[agent.loop] auto_lint` |
| `features.post_run_hook` | `[agent.loop] post_run_hook` (set a shell command string, not a boolean) |
| `features.recall` | `[agent.loop] recall_tool` |
| `features.summarize` | `[agent.loop] summarize_tool` |

Also removed in the same pass: `[multi_agent.routing]` (`enabled`,
`prefer_local`) — the default-chat `auto` heuristic now honors
`[brain_router] enabled` / `[brain_router] prefer_local`, one routing
surface — and the `complexity` Brain Router engine (`prompt` and
`deterministic` are the honest pair).
