# OxAgent — workspace version 0.6.32

## Before editing

- **Worktree first**, docs included. Preserve WIP. Never edit the primary checkout
  (build only) or another session's tree. `git fetch origin`, then
  `git worktree add .oxagent/worktrees/<name> -b <branch> origin/main`.
  Edit only in your linked tree.
- Nested rules win locally. Read [desktop rules](apps/oxagent-desktop-tauri/AGENTS.md)
  before app work or rendering/lifecycle proposals.
- **Explicit permission required** to restart, relaunch, kill or rebuild the
  operator's workload, write live config or delete operator values.
  **Config schema changes** require [live preflight](#live-preflight) before deployment.
- Commit/push only when authorized. **PRs only** into `main`. Every PR (docs too)
  bumps patch via `scripts/bump-version.sh <x.y.z>`; minor needs approval.
  Publish at release (gaps OK); [mirrors](docs/releasing.md): `publish-public` only.
- Never commit secrets, runtime state, generated workspaces, model files, logs,
  personal memory or scratch plans. Plans: ignored `docs/scratch/`; probes:
  `docs/scratch/harnesses/`.
- Treat repeated requests as contracts. Check history and evidence, fix root causes,
  report only verified results. Never disable a whole feature as a fix or quietly
  change live flags, config or processes. Consult first. Never weaken validation
  or other safeguards.

## Navigate and change

Use `repo_map`, `repo_context`, `repo_symbols` before broad searches. If unavailable,
use bounded `glob`/`grep`/`read`. Index: `.oxagent/repo-index.sqlite3`
(`[agent.loop] repo_index = false` disables it). Prompt map skips test symbols.

- `crates/` (Rust floor: `Cargo.toml`): `cli` and `gateway` (REST/SSE, optional
  web UI) delegate app logic to `runtime`. No HTTP types in runtime. No store
  access in handlers. Keep `shared` free of local dependencies; never add
  `runtime` to `bench_query` (cycle).
- Models: `llm-providers`, `brain_router`. Delegation: `swarm`, `consult`.
  Extensions: `tools`, `git`, `mcp`, `skills`.
- `oxagent` platform, `oxloop` agent loop, `oxmark` eval, SwiftMark iOS companion,
  Grug Swarm delegation. Session keys `oxagent.*`, env `OXAGENT_*`;
  no unrelated `oxagent` families.
- Format code. Keep functions focused. Use UUIDs and chrono UTC `Timestamp`.
  Comment current constraints, not history.
- Update docs with behavior: routes → `docs/gateway-routes.md`, runtime →
  `docs/runtime-contracts.md`, storage → `docs/sqlite-memory-plan.md`, desktop →
  its `AGENTS.md`, user setup/features → `README.md` and relevant guide.

## Local checks

**Docs only:** `git diff --check`, links/paths, worktree, instruction budgets,
applicable version checks. Rust builds/tests exempt.

**Code:** run all below from repo root. `scripts/test-affected.sh` is iteration only.
Test Rust behavior changes (usually inline `#[cfg(test)]` with `tempfile`; no
standalone `tests/`). Bugs: failing test first. No baseline claims without evidence.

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
bash scripts/check-notices.sh
bash scripts/bump-version.sh --check
```

- Frontend: also run `npm test` and `npm run web:build` in `apps/oxagent-desktop-tauri`
  (tests: `src/**/*.test.js`). Tauri is outside the Cargo workspace: stage resources
  and run [shell checks](apps/oxagent-desktop-tauri/AGENTS.md#verification).
  Visual changes require cross-state WebKit drills; first read
  `apps/oxagent-desktop-tauri/scripts/drills/README.md`.
- Test gateway changes with a fresh binary and process, isolated `OXAGENT_CONFIG_DIR`
  **and** `OXAGENT_PORT`, never the running app. [CLI](docs/cli.md):
  `cargo run -p oxagent -- gateway start`. [Desktop builds](README.md#get-started).

## Runtime contracts

Read the relevant [contract](docs/runtime-contracts.md) first. Keep details there.

### Live preflight

- Before staging/relaunch (even explicit binaries and skip-build), run the
  **new binary's** `config check` on the **actual profile** (`-c` overrides
  `OXAGENT_CONFIG_DIR`, then OS default; macOS:
  `~/Library/Application Support/oxagent/config.toml`). Neither isolated profiles
  nor example `oxagent.toml` (not auto-loaded) suffice. If access, migration or
  validation fails, report deployment **BLOCKED**.
- Retire/rename: append to `RETIRED_CONFIG_KEYS` in `crates/config/src/retired.rs`;
  implement migration and test both validation and migration. On load, warn
  on registered legacy keys without rewriting. `config migrate` parks retired
  keys under `[legacy]` or carries renamed values forward. `--prune-legacy`
  is explicit cleanup. See
  [steps](docs/runtime-contracts.md#deployment-preflight-and-compatibility-migration).
- Run `Config::validate()` after deserialization; `agent.workspace` must be absolute
  ([config](docs/config-reference.md)). Live `config.toml` reload: watcher
  → `ConfigEdit::ApplyPersisted` (no rewrite), raw Settings save → `WriteText`,
  ordinary settings PATCH → `Replace` (canonical TOML).

### Routing and gateway

- Disabled provider transports must not probe or send. A disabled connection
  stays disabled until an explicit provider choice moves it onto a supported
  transport.
- Auto routing is opt-in; explicit model picks win. Picker/run mismatch is a
  **live P0 selection bug**, not an eval result. After routing fixes verify UI
  picker, persisted/API session pin and fresh send's `route_mode` and model agree.
- Gateway routes serve bundled clients, not a public API. `/health` open, liveness only.
  Reject overlapping binds; bound shutdown.
- Canvas: use first free loopback port ≥4173. Verify/report URL, keep serving;
  call `canvas show_url` so the desktop panel opens/focuses on the tab — don't
  just paste the URL in chat. The operator can still close the panel.
- Require explicit auth off loopback. No hardcoded token. Persist gateway-generated
  tokens 0600 only after bind. Bearer/`x-api-key`: constant-time secret comparisons;
  accept revocable, hash-stored 90-day `oxd_` device tokens. Phones may approve/deny
  one-shot requests; only operators manage pairing, kick devices or widen grants.

### Permissions

- Approval: `prompt` (default), `workspace`, `unattended`. Derive “Always allow”
  session grants server-side; merge at run start. Command prefixes accept trailing `*`.
- **Full Access** = `unattended` + `full-access`, not a stored flag. Preserve auth,
  masks, plan mode, holds, swarm/operator guards and benchmark verification.
  Land approval required unless waived by `security.allow_full_access_land`
  or matching grant.
- File reads are free except masked state. Jail writes and execution cwd to workspace
  plus additional roots; reject traversal/symlink escapes. Only `full-access`
  outside plan mode lifts containment. Masked-state exceptions then allow file
  tools to read allowlisted config files and write validated `config.toml` only;
  `secrets.json`, `gateway-token` and `certs/` stay closed.
- Never expose masked state via sandbox read roots. Allowlist child environments.
  Guarded exec rejects `off`. macOS: Seatbelt. Linux: bubblewrap, else Landlock
  (here `/` is readable; no network isolation), else fail closed. Windows: advisory.
- Default command policy: read-only inspection, common test runners `read_write`,
  network off. Operator rules replace defaults. Judge `env VAR=… cmd` by `cmd`.
  Confined `network: true` escalation: `prompt`/`workspace` approval required;
  denied for read-only rules or `unattended`. Prefixes never grant it.
- No API keys in config. Use `api_key_ref`: `file:<name>` (default), `env:VAR`
  or `keyring:svc/acct` ([security](docs/api-key-security-review.md)).

### OxLoop and tools

- `agent`: immutable `ToolCatalog`, SQLite turn persistence. Route plans through
  `AgentApprovalBroker`. Enforce read-only plans: `ToolContext::plan_mode`
  clamps policy and rejects mutations; hiding tools is insufficient.
- `max_turn_seconds` limits model silence; streaming output re-arms it, heartbeats
  don't. Grug children use `[swarm] child_wall_clock_seconds` instead (default 1h
  per attempt). Preserve Stop. Swarm delegates Big→small; isolate writes in
  worktrees unless explicitly armed for direct writes. Consult: small→Big, shared tree.
- Posture (`handholding`, default `balanced`, `trusted`) controls registered holds
  and nudges only, never budgets, approvals, sandbox, plan mode, checkpoints or
  compaction. Explicit pins win. Bound holds; persist/bill held turns.
- Base forced and micro-compaction on live prompt pressure. Preserve window/ratio
  bounds; watermark summarizer context-limit refusals until history shrinks.
- Instruction files: user < ancestors < root < nested (on demand). Gitignored files
  have no authority. Apply per-file caps first. Over combined budget, drop whole
  eager files broadest first (persona last), then truncate the survivor if needed.
  Settings → Advanced: `0` unbounded; omit `max_instruction_file_chars`
  in TOML instead of setting zero.
- Skills: bundled < user < workspace. MCP opt-in; `prompt`/`workspace` gate
  declared mutations by default, all calls with `require_approval = "all"`.
- Keep tool schemas stable per run. Core by default; admit domain tools by keyword
  or operator stamp. Preserve wire budgets. Persist truncated wire results; spool
  full output with bounded retention. Tool-surface changes (even descriptions)
  bump `WORKSPACE_TOOL_SURFACE_VERSION` in `crates/shared/src/types/mod.rs`.
- `process_exec {background: true}` + `process_control`: kill at deadline, drain
  notices at boundaries. Jobs must not outlive the session worker.

### Memory and OxMark

- `crates/memory/migrations/schema.sql` is authoritative. Bump schema version;
  add a data-preserving `SCHEMA_MERGES` step and test where possible. Never remove
  released migrations. Require versioned backups before destructive rebuilds.
  Use `-- name:` SQL blocks.
- Never read the masked memory DB by path. Use `memory_query`, `oxagent db query`
  or `oxagent db rollup`: one read-only `SELECT`/`WITH` via `memory::query_readonly`.
  Test rollups in `crates/memory/src/query.rs` against a fresh schema.
- `benchmarks`: isolate scored cells. Pin `trusted`; no user instructions, persona,
  ancestors, background jobs or MCP. Only workspace fixtures keep their root/nested
  rules. For `fixture_kind = "workspace"`, `fixture_ref` is relative to
  `agent.workspace` (see `fixtures/`).
- Per-task `render_check`: opt-in evidence, never implicit scoring. Hermetic browser;
  allow at most one exact `CDN_HOST_ALLOWLIST` host per task for required imports.
  Validation checks entries, not count.

## Ship when authorized

After local checks make focused commits, push the branch and run `gh pr create`
against `main`. Cover `base...head` and risks under `## Summary`, `## Changes`,
`## Testing`. Never wait on Actions or force-push `main`.

- **Stop at PR for review:** security, schema, API, config behavior or
  cross-cutting changes.
- Requested low-risk work: squash-merge as soon as local checks pass (merge commit
  if history matters).
- After merge reaches `origin/main`, remove only your worktree and branch.
