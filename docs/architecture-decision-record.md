# Architecture Decision Record — OxAgent Runtime Rearchitecture

This document captures the target contracts and verified decisions from the completed OxAgent runtime rearchitecture.

---

## ADR-001: One transport-neutral application boundary

**Date:** 2026-07-30  
**Status:** Accepted; Phases 2–9 implementation verified

**Context:** The gateway crate (`crates/gateway`) was the de facto composition root — it loaded storage, built the agent fleet, wired Swarm/Consult/MCP/Brain Router, performed recovery flows, started workers, and constructed both REST and WebSocket state. The CLI duplicated some of this logic for in-process execution. There was no single application facade.

**Decision:** Create `OxAgentRuntime` as the single transport-neutral application boundary. The gateway becomes an authenticated HTTP/SSE/WebSocket adapter. The CLI either calls the gateway or explicitly constructs the same runtime in-process. Neither surface accesses `Memory`, `AgentPool`, schedulers, extension engines, or live run maps directly.

**Consequences:**
- One composition root for both gateway and CLI
- Gateway handlers use typed runtime services and focused transport modules; the architecture gate blocks feature-crate dependency drift and production Store access
- CLI process mode is explicit (`--in-process` or gateway)
- Requires renaming `crates/service` → `crates/runtime` (Phase 2)

---

## ADR-002: Immutable runtime generations

**Date:** 2026-07-30  
**Status:** Accepted (Phase 3)

**Context:** Provider reload swapped `AppState`'s pool and router engine but did not rebuild Consult or MCP wiring. `GatewayState` retained its startup pool. A successful settings update did not produce one coherent live runtime. MCP servers could be partially started (log-and-skip).

**Decision:** Build a complete candidate `RuntimeGeneration` (config, fleet, tools, engines, MCP clients) outside the live pointer, then atomically swap it via `ArcSwap`. A failed build leaves both disk config and the live generation unchanged. MCP startup returns `Result` — a server that won't start rejects the candidate generation.

**Consequences:**
- No surface or engine can observe a partially reloaded runtime
- Old MCP processes terminate after the last old-generation run releases them
- Transport settings (bind address, port) are not hot-swappable — they require a gateway restart
- `ToolCatalog` is immutable and built as part of generation construction (Phase 3b)

---

## ADR-003: Run-scoped extension bindings

**Date:** 2026-07-30  
**Status:** Accepted (Phase 4)

**Context:** `PoolOrchestrator` stored one process-wide `SwarmRunContext` behind a `Mutex`. The per-session launch guard reduced but did not eliminate clobbering — concurrent swarms in different sessions could overwrite each other's run context. Consult and approval bindings were similarly process-global.

**Decision:** Create per-run `RunBindings` with immutable context (run id, session id, workspace, approval policy, roster). `SwarmOrchestrator::for_run()` creates a new instance with the fresh context. Consult and approval brokers are bound per run, not stamped onto process-global agents.

**Consequences:**
- Two concurrent Swarms cannot read each other's run context (proved by `shared_run_context_is_not_overwritten_across_sessions`)
- Generation catalogs and Chat/Auto/Swarm/Consult bindings are immutable and run-scoped
- `set_run_context` and its `"unknown"` default context are deleted

---

## ADR-004: Typed internal event model

**Date:** 2026-07-30  
**Status:** Accepted (Phase 5)

**Context:** Engines emitted events as `GatewayMessage` with string event names and JSON payloads. The gateway broadcast bus was tightly coupled to the wire format. There was no typed internal event type.

**Decision:** Introduce `RuntimeEvent` with typed `RuntimeEventPayload` enum (8 variants). Engines emit typed events once. Gateway mappers translate them to the existing `GatewayMessage` event names and JSON payloads. The hub is a live-only `tokio::sync::broadcast` channel — no persistence, no replay.

**Consequences:**
- Runtime-owned agent, Swarm, benchmark, work, and generation paths use typed events; only the gateway mapper emits wire messages
- SSE and WebSocket subscribe to the same hub with per-kind filters
- CLI embedded mode subscribes directly and uses the same renderer inputs
- Durable event recording remains in the relevant engine/store path

---

## ADR-005: Centralized run supervision

**Date:** 2026-07-30  
**Status:** Accepted (Phase 5)

**Context:** Router, Swarm, benchmark, and agent runs each kept different in-memory handles and cancellation paths while also writing durable rows. There was no single answer to "what is running?" or "cancel this run."

**Decision:** Create one host-level `RunSupervisor` that owns launch registration, exclusivity (one top-level interactive run per session), parent-child linkage, cancellation tokens, join handles, cascading cancellation, and bounded drain. Mode-specific engines continue to own their result models and durable tables. No universal `runs` table.

**Consequences:**
- One supervisor answers "what is running?" and "cancel this run"
- Durable rows remain authoritative after completion/restart
- Parent cancellation reaches supervised interactive runs; benchmark, Consult, and approval cascade coverage remains

---

## ADR-006: Worker supervision in runtime lifecycle

**Date:** 2026-07-30  
**Status:** Accepted (Phase 6)

**Context:** The benchmark queue worker and session worker were started by the gateway's `serve()` function. Starting Axum created application workers. Embedded mode had no way to choose whether to start daemon workers.

**Decision:** Move workers into `WorkerSupervisor` owned by the runtime. `OxAgentRuntime::start()` returns a `RuntimeGuard` that keeps workers alive. Dropping the guard triggers a bounded drain. Workers are started in order and drained in reverse order.

**Consequences:**
- Starting Axum no longer creates application workers directly; benchmark and scheduled/checklist work are runtime-owned and share ordered recovery and bounded shutdown
- Embedded mode can explicitly choose whether to start daemon workers
- Recovery is testable without binding a network socket

---

## ADR-007: Authoritative SQLite persistence

**Date:** 2026-07-30  
**Status:** Accepted (Phase 1)

**Context:** Production persistence was passed around as `Arc<RwLock<Memory>>`, while `Memory` also contained a pooled SQLite store and in-memory snapshots. A broad application lock wrapped a backend that already had concurrency control. SQLite initialization failure logged a warning and continued without persistence.

**Decision:** Replace the externally synchronized facade with `memory::Store` that takes `&self` (internal synchronization). Production startup calls `Store::open_sqlite()` — failure aborts startup. SQLite is authoritative; no second mutable history/session snapshot is retained. The ephemeral backend is explicit test support only.

**Consequences:**
- No async task holds an application-wide lock while waiting on SQLite
- Production cannot silently start without its configured database
- Write failures propagate as typed errors

---

## ADR-008: Explicit CLI execution modes

**Date:** 2026-07-30  
**Status:** Accepted (Phase 8)

**Context:** The CLI used the gateway for some commands and fell back to in-process execution for others — with a `⚠` warning on `benchmark run`/`rerun`, silently on `sessions approval/handoff/workspace`. Process-model and availability behavior varied by command and environment.

**Decision:** CLI default mode uses or starts the managed gateway. If that fails, the command fails with an actionable error. Local execution requires `--in-process`. The existing `benchmark run --in-process` flag is generalized to all execution commands.

**Consequences:**
- Process mode is visible and deterministic from command-line arguments
- No automatic "gateway unavailable, run locally" behavior
- The same typed use case executes in both hosts

---

## ADR-009: No compatibility shims or feature flags

**Date:** 2026-07-30  
**Status:** Accepted; superseded in part by the unified `[features]` section (0.3.139)

**Context:** The rearchitecture is carried on a long-lived branch with incremental PRs. Temporary compile-time adapters may exist between commits.

**Decision:** No phase is complete while two runtime paths can execute the same operation. The branch merges to `main` only once all completion criteria are met. Do not ship a feature flag for the old architecture. Old shims, aliases, fallback paths, and dead code are deleted in Phase 9.

**Consequences:**
- No permanent compatibility shims or dual execution paths in the final architecture
- Transitional compatibility paths were removed before completion; CI architecture checks prevent their return
- Release notes must call out observable behavior changes (explicit CLI mode, strict Router/MCP/SQLite behavior)

**2026-08-06 amendment:** the unified `[features]` master switches (`docs/feature-flags.md`) do not resurrect the rejected pattern. This ADR banned flags that kept a *second runtime path* alive during the transition. `[features]` gates are single-path: they toggle whether one canonical implementation is wired in at generation build (or dispatched), never which of two implementations runs. Every flag defaults to the current behavior, and the gate-point map is a single table rather than a scatter of shims.

---

## ADR-011: MCP startup is best-effort

**Date:** 2026-09-21  
**Status:** Accepted (amends ADR-002's MCP clause and supersedes release-notes 0.3.0 "Strict MCP startup")

**Context:** ADR-002 required an MCP server that won't start to reject the candidate generation. The removed v1 integration enforced that strictness; its removal note (da24e076) also recorded that the feature shipped default-off with no enabling surface. Reintroducing MCP (0.4.56) against real vendor servers — flaky `npx`/`uvx` packages, remote endpoints with expiring tokens — made the strictness an availability hazard: one dead server would block gateway boot and every settings reload.

**Decision:** MCP server startup is best-effort. `build_generation` spawns each enabled server under its startup budget; a failure records a `failed` status (error + bounded stderr tail) in the runtime catalog and that server's tools are simply absent. Config *definition* errors (bad name, missing command) still fail loudly at validation — the operator's typo is a load-time error, not a runtime mystery. The atomic-generation swap itself is unchanged; only the strictness of one broker inside it is relaxed.

**Consequences:**
- A degraded MCP surface is visible data (`GET /api/v1/mcp/servers`, `oxagent mcp list`, desktop MCP Servers…), never an outage
- No background reconnect: a server that dies mid-generation fails its calls fast until the next reload
- ADR-002's text is retained as history; this ADR governs
