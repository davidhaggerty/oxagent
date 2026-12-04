-- Named SQL blocks for Brain Router run persistence (schema v23).
-- One row per launched router run. Lighter than swarm_runs — no children, no
-- fan-out: a router run is one classification + one turn.

-- name: upsert_router_run
-- Insert or replace a router run row. Used at launch to stamp the run's
-- immutable fields (message_excerpt, chosen_agent/role/strategy/confidence/
-- rationale created_at) alongside the routing decision. Terminal status
-- transitions use `update_router_run_status` instead, so launch fields are
-- never replayed from a (possibly evicted) in-memory handle.
INSERT OR REPLACE INTO router_runs
    (run_id, session_id, message_excerpt, status, chosen_agent, chosen_role, strategy, confidence, rationale, router_tokens, router_latency_ms, created_at, finished_at)
VALUES
    (:run_id, :session_id, :message_excerpt, :status, :chosen_agent, :chosen_role, :strategy, :confidence, :rationale, :router_tokens, :router_latency_ms, :created_at, :finished_at)

-- name: update_router_run_status
-- Targeted status transition that touches only mutable columns. Preserves the
-- launch fields + routing decision regardless of whether the in-memory handle
-- is still present. Used by the supervised task on turn completion.
UPDATE router_runs
SET status = :status, finished_at = :finished_at, run_tokens = :run_tokens, run_latency_ms = :run_latency_ms, error = :error
WHERE run_id = :run_id

-- name: get_router_run
-- Read a single router run by id.
SELECT * FROM router_runs WHERE run_id = :run_id

-- name: list_router_runs_for_session
-- List router runs for a session, most-recent first. Bounded by :limit.
SELECT run_id, session_id, message_excerpt, status, chosen_agent, chosen_role, strategy, confidence, rationale, router_tokens, router_latency_ms, run_tokens, run_latency_ms, created_at, finished_at, error
FROM router_runs WHERE session_id = :session_id ORDER BY created_at DESC LIMIT :limit

-- name: list_active_router_runs
-- All non-terminal runs — used by startup recovery to mark them interrupted.
SELECT * FROM router_runs WHERE status IN ('running')

-- name: search_router_decisions
-- Keyword scan over routing decisions for `recall_sessions` + the gateway
-- session-search DTO: matches the rationale, message excerpt, chosen agent,
-- or strategy. Positional ?N binds — the query parameter repeats in every
-- LIKE and a repeated `:name` in a statement binds unreliably (the C31
-- lesson). LIKE is ASCII case-insensitive; the FTS message search is
-- unicode-aware, a documented parity note at recall scale. Hidden sessions
-- excluded (the #757 rule applied to the router side). `s.title` rides along
-- so clients render the owning thread's name without a second lookup (the
-- `search_messages` projection's shape). Newest first, bounded by :limit.
SELECT r.run_id, r.session_id, s.title, r.chosen_agent, r.chosen_role, r.strategy, r.confidence, r.rationale, r.message_excerpt, r.created_at
FROM router_runs r
JOIN sessions s ON s.id = r.session_id
WHERE s.hidden = 0
  AND (
      r.rationale LIKE '%' || ?1 || '%'
      OR r.message_excerpt LIKE '%' || ?1 || '%'
      OR r.chosen_agent LIKE '%' || ?1 || '%'
      OR r.strategy LIKE '%' || ?1 || '%'
  )
ORDER BY r.created_at DESC
LIMIT ?2
