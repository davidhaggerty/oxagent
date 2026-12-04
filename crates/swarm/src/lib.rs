//! Grug Swarm — Big Brain delegation to small-Brain (Grug) children.
//!
//! A Big Brain agent plans a task, then delegates pieces of it to small-Brain
//! (Grug) child agents that each run on an isolated git worktree. The Big Brain
//! calls the `swarm_spawn` tool (N independent tasks); it routes through
//! [`PoolOrchestrator`], the [`SwarmOrchestrator`] impl that lives in this
//! crate.
//!
//! ## Crate topology
//!
//! The [`SwarmOrchestrator`] trait is defined in `crates/tools` and threaded
//! through `ToolContext` so the agent crate stays a leaf. This crate owns the
//! only implementation, [`PoolOrchestrator`], and the `swarm_spawn` tool that
//! calls it. At launch the gateway constructs the orchestrator, hands it to
//! the runtime generation's immutable catalog and per-run bindings onto the
//! Big-Brain agents. From then on swarm mode is just "the Big Brain has the
//! tool" — there is no separate run path.
//!
//! ## Terminology
//!
//! A **small Brain** (also called a **Grug**) is the worker child agent. We
//! use "small Brain" / "Grug" in identifiers and docs — never the misnomer
//! "GRUB".
//!
mod background;
mod channel;
mod flow;
mod orchestrator;
mod pr;
mod result;
mod roster;
mod tools;

pub use channel::{OperatorNoteLanding, WaveBoardRegistry, WaveBoardSnapshot};
pub use orchestrator::{built_in_agent_types, AgentType};
pub use orchestrator::{PoolOrchestrator, PoolOrchestratorHandle};
pub use result::{
    build_failed_grub_run_result, build_grub_run_result, run_parallelism,
    summarize_background_child, summarize_for_big_brain, wave_parallelism,
    wave_parallelism_from_step_counts, RunParallelism, WaveParallelism,
};
pub use tools::{
    grug_agent_tools, swarm_tools, GrugAgentTool, SwarmSpawnTool, SwarmStatusTool, SwarmSteerTool,
};
