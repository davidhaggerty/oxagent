#!/usr/bin/env bash
#
# check-architecture.sh — enforce the OxAgent runtime dependency direction.
#
# This is the repository gate for the runtime-rearchitecture target. Rules can
# remain record-only while a phase is being migrated, but completed boundaries
# are ratcheted into ENFORCED so they cannot regress silently.
#
# Why allowlists, not denylists: a denylist must chase every new crate, while
# an allowlist names exactly the local deps one boundary may take; anything
# else is a violation. A crate with no rule is unchecked, so every new crate
# ships with its own rule added here.
#
# Usage:
#   scripts/check-architecture.sh                  # report current violations
#   scripts/check-architecture.sh --enforce all    # strict mode: exit 1 on any violation
#   scripts/check-architecture.sh --enforce RULE   # enforce one rule, record the rest
#   scripts/check-architecture.sh --list           # show rules + current mode
#
# Rules (see enforce_rule / rule descriptions below):
#   dep-gateway gateway must depend only on runtime + shared + config (+ dev-only crates)
#   dep-bench-query bench_query must depend only on shared + config + tools + memory + benchmarks
#   dep-cli cli must not directly construct Memory/AgentPool/scheduler
#   dep-mcp mcp is a leaf client crate: shared + tools only
#   dep-swarm-service swarm must not depend on the service crate
#   no-service-crate the 'service' crate must not exist (post-rename)
#   no-agent-fleet crates/gateway/src/agent_fleet.rs shim must be gone
#   no-rwlock-memory Arc<RwLock<Memory>> must not appear in source
#   no-set-run-context SwarmOrchestrator::set_run_context / unknown default gone
#   router-in-brain-router RouterEngine trait lives in brain_router, not tools
#   gateway-state-clean gateway handlers must not touch runtime internals
#   gateway-store-boundary production gateway adapters do not query Store
#   no-tool-registry mutable ToolRegistry and registration setters are gone
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

MODE="record"          # record | enforce
ENFORCE_RULE="all"     # which rule to enforce when MODE=enforce

# Rules that are permanently enforced (ratcheted — their phases have landed).
# These always fail on a violation, even without `--enforce`.
ENFORCED=(
    dep-gateway
    dep-cli
    dep-mcp
    dep-bench-query
    dep-swarm-service
    no-set-run-context
    router-in-brain-router
    no-service-crate
    no-agent-fleet
    no-rwlock-memory
    gateway-state-clean
    gateway-store-boundary
    no-tool-registry
)

# ---- helpers (defined before the arg loop that may call them) ---------------

list_rules() {
  cat <<'EOF'
Rules and current mode (edit ENFORCED below to ratchet):

  dep-gateway         : enforce  — gateway -> runtime + shared + config only
  dep-bench-query     : enforce  — bench_query -> shared + config + tools + memory + benchmarks only
  dep-cli             : enforce  — cli -> runtime + gateway + shared + config only
  dep-mcp             : enforce  — mcp -> shared + tools only
  dep-swarm-service   : enforce  — swarm must not depend on service
  no-service-crate    : enforce  — service crate removed (renamed to runtime)
  no-agent-fleet      : enforce  — gateway/src/agent_fleet.rs shim gone
  no-rwlock-memory    : enforce  — Arc<RwLock<Memory>> absent from source
  no-set-run-context  : enforce  — SwarmOrchestrator::set_run_context gone
  router-in-brain-router: enforce — RouterEngine trait in brain_router, not tools
  gateway-state-clean : enforce  — handlers touch no runtime internals
  gateway-store-boundary: enforce — production adapters do not query Store
  no-tool-registry    : enforce  — immutable ToolCatalog is the only tool surface
EOF
}

# Record a violation. In enforce mode for this rule, set FAIL=1.
VIOLATIONS=0
FAIL=0
violation() {
  local rule="$1"; shift
  local msg="$*"
  VIOLATIONS=$((VIOLATIONS+1))

  # Determine whether this rule is enforced.
  local enforce_this=false
  if [[ "$MODE" == "enforce" ]] && { [[ "$ENFORCE_RULE" == "all" ]] || [[ "$ENFORCE_RULE" == "$rule" ]]; }; then
    enforce_this=true
  fi
  # Also enforce if the rule is in the ratcheted ENFORCED list.
  for enforced_rule in "${ENFORCED[@]}"; do
    if [[ "$enforced_rule" == "$rule" ]]; then
      enforce_this=true
      break
    fi
  done

  if $enforce_this; then
    FAIL=1
    printf 'FAIL [%s] %s\n' "$rule" "$msg"
  else
    printf 'record [%s] %s\n' "$rule" "$msg"
  fi

  # Record-mode violations are expected during the migration. Keep the
  # helper successful so `set -e` reaches the final aggregate status below.
  return 0
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --enforce) MODE="enforce"; ENFORCE_RULE="${2:-all}"; shift 2 ;;
    --list) list_rules; exit 0 ;;
    -h|--help) sed -n '2,40p' "$0"; exit 0 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

# ---- cargo metadata ---------------------------------------------------------

# Crates we recognize as "local" (path deps). Built from cargo metadata so it
# tracks reality, not a hand-maintained list.
graph_dir=$(mktemp -d)
trap 'rm -rf "$graph_dir"' EXIT
META_TMP="$graph_dir/metadata.json"
if ! cargo metadata --no-deps --format-version 1 > "$META_TMP" 2>/dev/null; then
  echo "check-architecture: cargo metadata failed — is the workspace buildable?" >&2
  exit 2
fi
# Local crates = workspace members with no registry source (.source == null).
# Finish extraction before consuming any rows. Process substitution loses
# the producer's exit status, even when it failed after emitting a prefix.
if ! jq -er '.packages[] | select(.source == null) | .name' "$META_TMP" > "$graph_dir/local"; then
  echo "check-architecture: cannot extract local packages from cargo metadata" >&2
  exit 2
fi

dep_targets_for() {
  local crate="$1"
  if ! grep -Fxq -- "$crate" "$graph_dir/local"; then
    echo "check-architecture: missing local package $crate in cargo metadata" >&2
    exit 2
  fi
  if ! jq -r --arg c "$crate" '
    .packages[]
    | select(.name == $c and .source == null)
    | .dependencies[]
    | select(.path != null)
    | select(.kind == null)            # null kind == normal/prod dep
    | "\(.name)\t\(.path)"
  ' "$META_TMP" > "$graph_dir/deps"; then
    echo "check-architecture: cannot extract dependencies for $crate" >&2
    exit 2
  fi
}

have_crate() { [[ -d "crates/$1" ]]; }

# Record a violation. In enforce mode for this rule, set FAIL=1.
# (violation() defined above, near the arg loop.)

# ---- rules -------------------------------------------------------------------

# dep-gateway: gateway may depend ONLY on runtime + shared + config (+ transport
# dev crates). Feature crates (agent, benchmarks, swarm, …) are forbidden here.
rule_dep_gateway() {
  have_crate gateway || return 0
  local allowed="runtime shared config"
  dep_targets_for gateway
  while IFS=$'\t' read -r dep _path; do
    [[ -z "$dep" ]] && continue
    # Skip non-local (workspace) crates: the allowlist only governs local deps.
    if ! grep -Fxq -- "$dep" "$graph_dir/local"; then continue; fi
    if ! printf '%s\n' $allowed | grep -qx "$dep"; then
      violation dep-gateway "gateway depends on '$dep' (allowed: $allowed)"
    fi
  done < "$graph_dir/deps"
}

# dep-bench-query: the benchmark query sidecar reads the memory DB and the
# benchmark registry crates directly; the runtime facade is not in its
# dependency set.
rule_dep_bench_query() {
  have_crate bench_query || return 0
  local allowed="shared config tools memory benchmarks"
  dep_targets_for bench_query
  while IFS=$'\t' read -r dep _path; do
    [[ -z "$dep" ]] && continue
    if ! grep -Fxq -- "$dep" "$graph_dir/local"; then continue; fi
    if ! printf '%s\n' $allowed | grep -qx "$dep"; then
      violation dep-bench-query "bench_query depends on '$dep' (allowed: $allowed)"
    fi
  done < "$graph_dir/deps"
}

# dep-cli: CLI is a transport/presentation host. Feature crates are reached
# through runtime; only runtime, gateway, shared, and config are direct local
# production dependencies.
rule_dep_cli() {
  have_crate cli || return 0
  local allowed="runtime gateway shared config"
  dep_targets_for oxagent
  while IFS=$'\t' read -r dep _path; do
    [[ -z "$dep" ]] && continue
    if ! grep -Fxq -- "$dep" "$graph_dir/local"; then continue; fi
    if ! printf '%s\n' $allowed | grep -qx "$dep"; then
      violation dep-cli "cli depends on '$dep' (allowed: $allowed)"
    fi
  done < "$graph_dir/deps"
}

# dep-mcp: the MCP client is a leaf next to swarm/consult — it may depend on
# shared + tools only. Consumers reach it through runtime (the facade owns
# generation construction and the status catalog); gateway and cli are held
# out by their own allowlists, which never listed mcp.
rule_dep_mcp() {
  have_crate mcp || return 0
  local allowed="shared tools"
  dep_targets_for mcp
  while IFS=$'\t' read -r dep _path; do
    [[ -z "$dep" ]] && continue
    if ! grep -Fxq -- "$dep" "$graph_dir/local"; then continue; fi
    if ! printf '%s\n' $allowed | grep -qx "$dep"; then
      violation dep-mcp "mcp depends on '$dep' (allowed: $allowed)"
    fi
  done < "$graph_dir/deps"
}

# dep-swarm-service: swarm must not depend on the (doomed) service crate.
# Already true as a task in Phase 2; this guards against re-introduction.
rule_dep_swarm_service() {
  have_crate swarm || return 0
  dep_targets_for swarm
  while IFS=$'\t' read -r dep _path; do
    [[ -z "$dep" ]] && continue
    if [[ "$dep" == "service" ]]; then
      violation dep-swarm-service "swarm depends on 'service' (should be removed)"
    fi
  done < "$graph_dir/deps"
}

# no-service-crate: after the Phase 2 rename, 'service' must not exist.
rule_no_service_crate() {
  if have_crate service; then
    violation no-service-crate "crates/service still exists (rename to runtime pending — Phase 2)"
  fi
}

# no-agent-fleet: the extraction shim must be gone.
rule_no_agent_fleet() {
  if [[ -f crates/gateway/src/agent_fleet.rs ]]; then
    violation no-agent-fleet "crates/gateway/src/agent_fleet.rs shim still present"
  fi
}

# no-rwlock-memory: Arc<RwLock<Memory>> must not appear in source.
# (Phase 1 exit criterion — recorded until then.)
rule_no_rwlock_memory() {
  local matches
  matches=$({ grep -rnE 'Arc<RwLock<Memory>>|Arc<RwLock<Memory' crates --include='*.rs' 2>/dev/null || true; } | wc -l | tr -d ' ')
  if [[ "$matches" -gt 0 ]]; then
    violation no-rwlock-memory "$matches Arc<RwLock<Memory>> occurrence(s) in crates/ (Phase 1 removes them)"
  fi
}

# no-set-run-context: the process-wide mutable Swarm context must be gone.
rule_no_set_run_context() {
  if grep -rnE 'fn set_run_context' crates/swarm/src crates/tools/src >/dev/null 2>&1; then
    violation no-set-run-context "SwarmOrchestrator::set_run_context still present (Phase 4)"
  fi
}

# router-in-brain-router: RouterEngine trait must live in brain_router, not tools.
rule_router_in_brain_router() {
  if grep -rnE 'trait RouterEngine' crates/tools/src >/dev/null 2>&1; then
    violation router-in-brain-router "RouterEngine trait still in crates/tools (should move to brain_router — Phase 3)"
  fi
}

# gateway-state-clean: handlers must not reach into runtime internals.
# Mirrors the Phase 7 exit-criteria grep (note: includes state.agents, the
# swappable Arc<RwLock<Arc<AgentPool>>>).
rule_gateway_state_clean() {
  [[ -d crates/gateway/src/http ]] || return 0
  local matches
  matches=$({ grep -rnE 'state\.(memory|agents|config|benchmark_scheduler|swarm_runs|router_runs|worker_notify)([^A-Za-z0-9_]|$)' \
            crates/gateway/src/http 2>/dev/null || true; } | wc -l | tr -d ' ')
  if [[ "$matches" -gt 0 ]]; then
    violation gateway-state-clean "$matches gateway handler access(es) to runtime internals (Phase 7)"
  fi
}

# gateway-store-boundary: only test fixtures (http/mod.rs / http/tests.rs) may
# inspect the runtime store. Production adapters use typed runtime services
# instead.
rule_gateway_store_boundary() {
  [[ -d crates/gateway/src/http ]] || return 0
  local matches
  matches=$({ rg -n 'runtime\.store\(\)|\.runtime[[:space:]]*\.store\(\)' crates/gateway/src/http \
      -g '*.rs' -g '!mod.rs' -g '!tests.rs' 2>/dev/null || true; } | wc -l | tr -d ' ')
  if [[ "$matches" -gt 0 ]]; then
    violation gateway-store-boundary "$matches production gateway Store access(es)"
  fi
}

# no-tool-registry: generation and run construction must use immutable catalogs.
rule_no_tool_registry() {
  local matches
  matches=$({ rg -n '\bToolRegistry\b|set_swarm_orchestrator' crates \
      -g '*.rs' 2>/dev/null || true; } | wc -l | tr -d ' ')
  if [[ "$matches" -gt 0 ]]; then
    violation no-tool-registry "$matches mutable tool-registry/setter reference(s) remain"
  fi
}

# ---- run ---------------------------------------------------------------------

rule_dep_gateway
rule_dep_cli
rule_dep_mcp
rule_dep_bench_query
rule_dep_swarm_service
rule_no_service_crate
rule_no_agent_fleet
rule_no_rwlock_memory
rule_no_set_run_context
rule_router_in_brain_router
rule_gateway_state_clean
rule_gateway_store_boundary
rule_no_tool_registry

echo "---"
if [[ "$VIOLATIONS" -eq 0 ]]; then
  echo "check-architecture: no violations of target architecture. ✅"
  exit 0
fi
if [[ "$FAIL" -eq 1 ]]; then
  echo "check-architecture: $VIOLATIONS violation(s), enforced rule(s) failed. ❌"
  exit 1
fi
echo "check-architecture: $VIOLATIONS violation(s) recorded; enforced rules are clean."
exit 0
