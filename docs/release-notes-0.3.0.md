# OxAgent 0.3.0 — Runtime Rearchitecture

> **Status:** Historical release notes, superseded by later releases. The contracts
> below are documented in [`docs/runtime-contracts.md`](runtime-contracts.md).

## Architecture changes

- **`OxAgentRuntime` facade** — the transport-neutral application boundary is used by gateway and CLI paths. The gateway is limited to authentication, validation, DTO mapping, and stream adaptation.
- **`crates/service` renamed to `crates/runtime`** — the service layer is now the runtime crate. Gateway and CLI both call the same typed runtime services.
- **Immutable `RuntimeGeneration`** — one atomic snapshot per run. Config, fleet, tools, engines, and MCP clients are built together and swapped atomically via `ArcSwap`. A failed reload leaves both disk config and the live generation unchanged.
- **Immutable `ToolCatalog`** — built once during generation construction, frozen thereafter. Agent construction and per-run scoping no longer mutate a shared tool registry.
- **Run-scoped extension bindings** — Swarm, Consult, approval, and the main Chat/Auto/Swarm launch paths use per-run bindings with concurrency coverage.
- **Centralized `RunSupervisor`** — host-level supervision owns interactive launch registration, exclusivity, cancellation, parent links, and bounded drain; legacy live Router/Swarm maps are removed.
- **Typed `EventHub`** — runtime-owned Swarm, benchmark, OxLoop, and generation paths emit typed payloads, and gateway mappers translate them to the existing wire format.
- **Runtime worker lifecycle** — benchmark queue execution, scheduled work, startup recovery, orphan cleanup, and bounded shutdown are owned by `OxAgentRuntime`.
- **`memory::Store`** — authoritative SQLite facade with `&self` operations and internal synchronization. No outer `RwLock<Memory>`. SQLite initialization failure aborts startup.
- **Gateway adapter boundary** — `AppState`/`GatewayState` and the fleet shim are deleted. `TransportState` carries only transport resources; route composition, session resources, Swarm resources, and shared transport state are split into focused modules. Gateway production dependencies are limited to `runtime`, `shared`, and `config`.

## Behavior changes

### Explicit CLI modes

- `oxagent benchmark run` defaults to the managed gateway. If the gateway is unreachable, the command fails with an actionable error — no automatic fallback to local execution.
- `--in-process` is the sole explicit embedded-runtime mode, generalized from `benchmark run` to all execution commands.
- `gateway start` is the only way to run the gateway. CLI no longer starts a gateway implicitly.

### Strict MCP startup

- An enabled, configured MCP server that cannot start **rejects the candidate runtime generation**. No more silent log-and-skip — if MCP is enabled and a server fails, the config reload or runtime build fails.
- Disabled MCP servers remain inert (no change).

### Strict SQLite initialization

- SQLite open/initialize failure **aborts startup**. Previously it logged a warning and continued without persistence.

### No deprecated tool aliases

- The pre-Phase-2 delegation tool-name aliases (`delegate` → `swarm_spawn`, `swarm_investigate` → `swarm_spawn`) are removed. Models that still emit them will get an "undeclared tool" error.

### Architecture checks enforced in CI

- `scripts/check-architecture.sh --enforce all` is the CI architecture gate. It enforces:
  - Gateway must depend only on `runtime` + `shared` + `config`
  - CLI must not construct `Memory`, `AgentPool`, or benchmark schedulers directly
  - No `SwarmOrchestrator::set_run_context` or `"unknown"` default run context
  - `RouterEngine` trait lives in `brain_router`, not `tools`
  - No `Arc<RwLock<Memory>>` in source
  - Gateway handlers must not touch runtime internals
  - Production gateway adapters must not query Store
  - Mutable ToolRegistry and pool-wide extension setters are absent
  - MCP startup is strict-only
  - `service` crate does not exist

## Migration notes

### Config

No config changes required. The `[mcp]` section remains opt-in (`enabled = false` default). The `[brain_router]` section is unchanged.

### SQLite

Schema v26 is preserved. No migration required. SQLite is now authoritative — if you were relying on the in-memory fallback when SQLite was unavailable, that path no longer exists.

### CLI scripts

- If you use `oxagent benchmark run` without `--in-process`, ensure the gateway is running (`oxagent gateway start --background`); the runtime-owned queue worker executes the queued run.
- If you use `--in-process`, the behavior is unchanged from the previous `--in-process` flag on `benchmark run`.

### Desktop

The desktop app is unchanged. It continues to spawn and manage its own gateway process.

## Build

```bash
cargo build --release -p oxagent
cd apps/oxagent-desktop-tauri
npm install && npm run build
```

## Full changelog

- `crates/service` → `crates/runtime`
- `crates/gateway/src/agent_fleet.rs` deleted
- `crates/shared/src/events.rs` — `RuntimeEvent`, `RuntimeEventPayload`, `EventHub`, `BroadcastEventHub`
- `crates/shared/src/supervisor.rs` — `RunSupervisor` trait, `RunKind`, `RunTicket`, `RunStatus`, `RunSnapshot`
- `crates/shared/src/worker.rs` — `WorkerSupervisor` trait, `Worker` trait, `RuntimeGuard`
- `crates/tools/src/catalog.rs` — `ToolCatalog`, `ToolCatalogBuilder`
- `crates/tools/src/registry.rs` — `TOOL_NAME_ALIASES` removed, `resolve_name()` removed
- `crates/mcp/src/lib.rs` — `spawn_servers_strict()` added
- `crates/gateway/src/mapping.rs` — event-to-wire mappers
- `crates/gateway/src/error_mapping.rs` — error-to-HTTP-status mappers
- `scripts/check-architecture.sh` — 2 rules ratcheted to enforce, `ENFORCED` array mechanism
- `docs/runtime-contracts.md` — completed phase tracker and verification evidence
