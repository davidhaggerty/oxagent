//! Consult — Small-Brain reach-up to a Big-Brain agent for guidance mid-turn.
//!
//! A Small-Brain agent running a long-horizon task hits a hard sub-question —
//! an architectural choice, a tricky failure, a decision beyond its scope.
//! Rather than flail or burn its iteration budget, it calls the `consult` tool
//! to ask the Big Brain one focused question and get back its full reasoning
//! plus any drafted changes. This is the inverse-direction sibling of Grug
//! Swarm: swarm lets a Big Brain fan work *down* to Small-Brain children;
//! consult lets a Small Brain reach *up* for guidance.
//!
//! ## Crate topology
//!
//! The [`ConsultBroker`] trait is defined in `crates/tools` and threaded
//! through `ToolContext::consult_broker` so the agent crate stays a leaf. This
//! crate owns the only implementation, [`Broker`], and the `consult` tool that
//! calls it. The runtime constructs the broker in each immutable generation and
//! supplies it through the run-scoped `RunBindings::consult` field.
//!
//! ## No worktree, no apply step
//!
//! Unlike swarm children, a consult runs on the Small Brain's own
//! session/workspace, not an isolated worktree. A reach-up is a sub-question
//! *inside* the Small Brain's turn, not a parallel fan-out. The Big Brain sees
//! the same files the Small Brain is working on and (when configured for
//! writes) can draft edits the Small Brain immediately adopts. There is
//! therefore no `git::Worktree`, no durable-ref apply step, and no
//! consult-specific SQLite tables — consult runs are ordinary agent runs on a
//! child session, already persisted by the existing `agent_runs` machinery.
//!
//! ## One level only
//!
//! The Big Brain answering a consult does **not** get the `consult` tool —
//! its builtin allowlist is capped at the same set a read-only/write swarm
//! child gets, minus `swarm_spawn`/`swarm_apply`/`consult`. A consult cannot
//! recurse. This is enforced by the builtin-tool allowlist the broker passes
//! to [`AgentPool::run_to_trajectory_consult`].
//!
//! [`AgentPool::run_to_trajectory_consult`]: ../../agent/fleet/struct.AgentPool.html#method.run_to_trajectory_consult

mod broker;
mod result;
mod tool;

pub use broker::Broker;
pub use tool::{consult_tools, ConsultTool};
