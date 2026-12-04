# OxAgent — Repository Guide for Agents

OxAgent is a local-first coding-agent platform: **OxLoop** executes agent turns,
**OxMark** evaluates models, and desktop and CLI share a SQLite-backed Rust runtime.
This file is an operational map, not a second implementation reference.

## Safety and shipping gates

- **Worktree first:** make every change, including docs, in your own worktree off
  current `main`; never edit the primary checkout or another session's worktree.
  Preserve existing WIP. Fetch `origin`, then use
  `git worktree add .oxagent/worktrees/<name> -b <branch> origin/main`.
  The primary checkout is a **build target, never an edit surface**.
  `scripts/check-worktree.sh` rejects a dirty primary checkout; it accepts linked worktrees.
- **PR first:** every change lands on `main` through a pull request against
  `main`, never a commit or push straight to `main`; details in
  [Change completion](#change-completion).
- **Config schema changes** require live-profile compatibility and new-binary
  validation before deployment; see [Live operations](#live-operations).
- **No surprise deployment:** do not restart, relaunch, kill, or rebuild the
  operator's running workload without explicit permission.
- **The version changes in the release commit, not the PR:** `bump-version.sh
  <x.y.z>` runs once per release and `--check` verifies all eight locations;
  a minor bump needs operator approval. Local checks are the gate.
- Read [desktop instructions](apps/oxagent-desktop-tauri/AGENTS.md) before touching
  that app. Nested instruction files take precedence within their subtrees.
- Never commit secrets, runtime state, generated workspaces, model files, logs,
  personal memory, or scratch plans. Plans and probe harnesses belong in
  gitignored `docs/scratch/` (harnesses under `docs/scratch/harnesses/`).
- **Mirror publishes:** `publish-public` only — [releasing](docs/releasing.md).

## Find the implementation

| Area | Entry point / responsibility |
| --- | --- |
| Workspace | `Cargo.toml`: crate roster, dependencies, Rust requirement, version |
| Application boundary | `crates/runtime`: transport-neutral services; no HTTP types |
| Gateway | `crates/gateway`: authenticated REST/SSE, lifecycle, bundled browser UI |
| Agent execution | `crates/agent`: OxLoop, context, tool dispatch, persistence |
| Evaluation | `crates/benchmarks`: OxMark runner and scoring; `crates/bench_query`: queries |
| Models and delegation | `crates/llm-providers`, `brain_router`, `swarm`, `consult` |
| Storage and config | `crates/memory`, `crates/config`; config: `oxagent.toml` (example) + `docs/config-reference.md`; analytics: `memory_query` / `oxagent db query\|rollup` |
| Tools and extensions | `crates/tools`, `crates/git`, `crates/mcp`, `crates/skills` |
| Clients | `crates/cli`; `apps/oxagent-desktop-tauri` (vanilla JS/Vite + Tauri v2) |
| Shared contracts | `crates/shared`: no local crate dependencies |
| Benchmark inputs | `fixtures/`: workspace-relative `fixture_ref` for `fixture_kind = "workspace"` |

Use `repo_map`, `repo_context`, and `repo_symbols` before broad searches. The lazy
index lives at `.oxagent/repo-index.sqlite3`; `[agent.loop] repo_index = false`
or per-tool disabling can remove the tools. If unavailable, use bounded
`glob`/`grep`/`read`. `scripts/install-mcp-config.sh` exposes the index to MCP clients.

Rust 2021, Tokio, Axum, reqwest/rustls, rusqlite/SQLite WAL, serde/TOML,
and `tracing`. Workspace version 0.5.0; see `Cargo.toml` for the Rust floor.

Dependency edges are enforced by `scripts/check-architecture.sh --enforce all`.
In particular, `bench_query` must not depend on `runtime`; gateway delegates
application behavior to runtime rather than reimplementing it in HTTP handlers.

## Build, test, and run

Run from the repository root:

```bash
cargo fmt --all
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-worktree.sh
bash scripts/check-agents-md-size.sh
bash scripts/check-comments.sh
bash scripts/check-architecture.sh --enforce all
bash scripts/check-deps.sh
bash scripts/bump-version.sh --check
```

- Code changes require the full Rust pipeline, plus relevant client checks below.
  `scripts/test-affected.sh` is a fast inner loop, not a replacement for that gate.
- Docs-only changes are exempt from Rust builds/tests; still check diff whitespace,
  links/paths, instruction budgets, and version consistency when applicable.
- Rust behavior changes need tests, usually inline `#[cfg(test)]` with `tempfile`;
  do not introduce standalone `tests/` directories. Reproduce bugs with a failing
  test before fixing them. Do not dismiss failures as baseline without evidence.
- Frontend changes also require `npm test` and `npm run web:build` in
  `apps/oxagent-desktop-tauri`. Tests co-locate as `src/**/*.test.js`.
- The Tauri shell is outside the root Cargo workspace. Follow the
  [desktop verification guide](apps/oxagent-desktop-tauri/AGENTS.md#verification)
  to stage resources and run its Cargo checks separately.
- Visual changes need relevant drills across view states; read
  `apps/oxagent-desktop-tauri/scripts/drills/README.md`. WebKit is the desktop
  rendering-parity gate; unit tests alone do not validate layout.

Common CLI entry points (after configuring a provider):

```bash
cargo run -p oxagent -- gateway start
cargo run -p oxagent -- agent -i
cargo run -p oxagent -- run --message "Inspect this project" --workspace /absolute/path
cargo run -p oxagent -- db query "SELECT status, COUNT(*) FROM agent_runs GROUP BY status"
cargo run -p oxagent -- db rollup usage_by_model --format table
```

See [README](README.md#get-started) for desktop source builds and
[CLI guide](docs/cli.md) for configuration and command details. `oxagent.toml`
is an example, **not loaded automatically**. New gateway code requires a fresh
binary and process: verify with an isolated `OXAGENT_CONFIG_DIR` and
`OXAGENT_PORT`, not the operator's running app.

## Live operations

- Retiring or renaming config keys requires `RETIRED_CONFIG_KEYS` in
  `crates/config/src/retired.rs`, migration behavior, and validation tests.
  Loading tolerates registered legacy keys with warnings and leaves the file
  untouched. `config migrate` parks retired keys under `[legacy]` or carries
  renamed values forward; `--prune-legacy` is explicit cleanup.
- Run the **new binary's** `config check` against the **actual target profile**
  (`-c`, `OXAGENT_CONFIG_DIR`, or OS default) before staging/relaunch. An isolated
  profile or edited example does not validate live config. Desktop preparation
  checks explicit-binary and skip-build paths too.
- Never weaken validation, delete operator values, or write live config without
  explicit authorization. If migration or access is blocked, report deployment
  as **BLOCKED**. Full procedure:
  [deployment preflight](docs/runtime-contracts.md#deployment-preflight-and-compatibility-migration).
- Config edits are live: the gateway watches its own `config.toml` and applies an
  edit (editor, agent, or Settings → Advanced → Config file) through the same
  `ConfigEdit::ApplyPersisted` reload the settings PATCH routes use, with no
  restart and no rewrite of the operator's text. Settings PATCH routes land
  through `ConfigEdit::Replace`, which persists canonical TOML.
  `Config::validate()` follows deserialization; `agent.workspace` is absolute.
  macOS default: `~/Library/Application Support/oxagent/config.toml`.
- Explicit model picks outrank automation. A picker/run-model contradiction is
  a live P0 selection bug, not an acceptable evaluation result. After a routing
  fix, verify the session pin, a fresh send's `route_mode`, and picker display
  agree using persisted/API state and the UI, not assumptions.
- Repeated demands are standing contracts: check history and existing evidence,
  address the root cause, and state only what has actually been verified.
  Never fix a complaint by disabling the whole feature or quietly changing live
  flags, config, or processes; consult first.

## Contracts to preserve

Read the relevant section of [runtime contracts](docs/runtime-contracts.md)
before changing these areas. Keep this summary short; mechanisms belong there.

### Execution and context

- OxLoop uses an immutable `ToolCatalog`, `AgentApprovalBroker`, and SQLite turn
  persistence. `max_turn_seconds` bounds ordinary model turns, including
  provider retries. Grug children use their own `[swarm] child_wall_clock_seconds`
  deadline (60 minutes per execution attempt), not the parent watchdog. Explicit
  Stop remains available.
- Posture (`handholding|balanced|trusted`, default balanced) affects registered
  hold/nudge gates, never budgets, approvals, sandbox, plan mode, checkpoints, or
  compaction. Explicit pins win; scored cells pin `trusted`. Holds are bounded
  checkpoints and persist/bill the held turn.
- Context pressure is measured from the live run prompt. Forced compaction and
  micro-compaction share that basis; context-limit refusals remain watermarked
  until history shrinks. Preserve configured window/ratio bounds.
- Instruction precedence is user < ancestors < root < nested; scored cells strip
  the user tier, the persona, and the ancestor tier always (fixture cells keep
  the fixture's own root/nested files). Total-budget trimming drops broader
  tiers whole before optional per-file structure-preserving caps; `0` is
  unbounded. Controls live in Settings → Advanced. Repo-map extraction excludes
  test symbols.
- Keep tool schemas stable within a run and preserve wire budgets. Core tools
  are default; domain admission uses keywords/operator stamps. Persisted tool
  results equal the truncated wire view; spool full output with bounded retention.
  A tool-surface change, including descriptions, bumps
  `WORKSPACE_TOOL_SURFACE_VERSION` in `crates/shared/src/types/mod.rs`.
- Background jobs use `process_exec {background: true}` and `process_control`;
  the deadline is kill-at, notices drain at boundaries, scored runs disable them,
  and jobs never outlive their session worker.
- Plan mode is read-only **by enforcement**, not just tool visibility:
  `ToolContext::plan_mode` clamps policy and rejects mutations. Plans use the
  approval broker; do not bypass it.
- Swarm delegates Big→small in isolated worktrees; Consult reaches small→Big on
  a shared workspace. Auto routing is opt-in; explicit session picks win.

### Persistence and surfaces

- `crates/memory/migrations/schema.sql` is authoritative. Schema changes need a
  version bump and data-preserving `SCHEMA_MERGES` entry/test where possible.
  Never remove released migrations; destructive rebuilds require a versioned
  backup. SQL belongs in titled query blocks.
- Benchmarks isolate state. Per-task `render_check` is opt-in and record-only,
  with a hermetic browser (a task may exempt one listed public CDN — a brief
  whose artifact imports its library from one cannot be judged otherwise, and
  the exemption is that exact host: see `CDN_HOST_ALLOWLIST`); do not turn
  rendering evidence into an implicit score.
- `/health` is open and liveness-only. Binds refuse overlap; shutdown is bounded.
  Gateway routes are for bundled clients, not a supported third-party API.
- Canvas is operator-opened: serve on loopback at the first free port ≥4173,
  verify/report the URL, keep it running, and never force the panel open.
- Desktop rendering, transcript ownership, streaming, and shell supervision have
  their own [nested guide](apps/oxagent-desktop-tauri/AGENTS.md). Read it before
  proposing rendering or lifecycle changes.

### Security

- Gateway auth accepts Bearer/`x-api-key` or per-device tokens; no hardcoded
  default. Generated gateway secrets persist with mode 0600 only after a
  successful bind; non-loopback binds require explicit auth. Comparisons are
  constant-time. Pairing mints hash-stored, revocable `oxd_…` device tokens with a 90-day lifetime;
  phone-profile pairing, kick, and approval grants are operator-only.
- Approvals: `prompt` (default), `workspace`, `unattended`. Session “Always allow”
  grants derive server-side and merge at run start; approved command prefixes
  support a trailing `*`.
- macOS uses Seatbelt; Linux uses bubblewrap fail-closed with Landlock fallback;
  Windows isolation is advisory. Sandbox `off` is rejected. Child environments
  are allowlisted; sandbox read roots never expose masked operator state.
- Full Access derives from unattended + full-access, never a stored boolean.
  It does not bypass auth, plan mode, land approval (unless explicitly opted
  out), swarm/operator guards, benchmark verification, masked-state denial
  (it reads the config dir's own files and may write `config.toml`, a settings
  file whose keys live behind `api_key_ref`; `secrets.json`, the gateway token,
  and `certs/` stay closed), or holds. Do not weaken safeguards to make a check
  pass.
- Default command policy permits read-only inspection and common test runners
  at `read_write`, network off. `network: true` asks for escalation under
  prompt/workspace; unattended+confined denies it and prefix grants cannot allow
  it. Judge `env VAR=… cmd` by the wrapped command. Operator policy blocks
  replace the default wholesale.
- Reads are free except masked state; writes and execution cwd are jailed to
  workspace/additional roots, with traversal and symlink escapes rejected.
- The memory database is masked state, so it is never read by path. Analytics go
  through `memory_query` (tool) or `oxagent db query|rollup` (CLI), one shared
  `memory::query_readonly` that opens the file read-only and admits a single
  SELECT/WITH — it cannot write a row. Curated rollups live in
  `crates/memory/src/query.rs`; a test runs each against a fresh schema.
- API keys never go in config: use `api_key_ref = "file:<name>"` (default),
  `env:VAR`, or `keyring:svc/acct`. MCP is opt-in and approval-gated, disabled
  for scored benchmarks. Skills resolve bundled < user < workspace.
  See [key security](docs/api-key-security-review.md).

## Change completion

- Keep functions focused. Format code and use UUIDs and chrono UTC `Timestamp`.
  Comments explain current constraints, not history (`check-comments.sh`).
- Naming: `oxagent` = platform, `oxmark` = eval, `oxloop` = loop; SwiftMark = iOS
  companion, Grug Swarm = swarm flavor. Session keys use `oxagent.*`, env uses
  `OXAGENT_*`; do not invent unrelated `oxagent`-prefixed families.
- Update docs with behavior: routes → `docs/gateway-routes.md`; runtime →
  `docs/runtime-contracts.md`; memory/storage → `docs/sqlite-memory-plan.md`;
  desktop contracts → nested `AGENTS.md`; user setup/features → `README.md` and
  the relevant user guide. Do not present unexposed routes as public.
- Commit/push only when authorized. When shipping, make focused commits after
  local checks; the bump lands in the release commit, not each PR; push the
  branch and open
  the PR with `gh pr create`, its body carrying `## Summary`, `## Changes`, and
  `## Testing` over the full base-to-head range plus risks.
- Requested low-risk work merges as soon as local checks pass, squash-merged
  into one logical change (a merge commit when the history matters);
  **security/schema/API/config behavior or cross-cutting changes stop at the PR
  for review**. Never wait on Actions or force-push `main`. After merge reaches
  `origin/main`, remove only your worktree and branch.
