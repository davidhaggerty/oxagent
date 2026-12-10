//! Common types and protocols used across the OxAgent platform.

pub mod activity;
pub mod api;
pub mod brain_router;
pub mod canvas;
pub mod child_env;
pub mod command_policy;
pub mod compaction;
pub mod consult;
pub mod decisions;
pub mod error;
pub mod events;
pub mod failover;
pub mod fd;
pub mod features;
pub mod goal;
pub mod instructions;
pub mod local_provider;
pub mod model_catalog;
pub mod output_guard;
pub mod private_fs;
pub mod recovery;
pub mod render_check;
pub mod session_keys;
pub mod session_work;
pub mod supervisor;
pub mod swarm;
pub mod swarm_digest;
#[cfg(any(test, feature = "test-support"))]
pub mod test_artifacts;
pub mod text;
pub mod tokens;
pub mod types;
pub mod verification;
pub mod worker;
pub mod workspace;
pub mod workspace_state;

pub use activity::*;
pub use command_policy::*;
pub use error::Error;
pub use session_work::*;
pub use types::*;
pub use verification::*;
