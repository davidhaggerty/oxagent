//! Outcome of running a benchmark task's verification commands.
//!
//! The command-parsing and subprocess execution that produces these results
//! lives in the `benchmarks` crate (`benchmarks::verification`), which is the
//! sole consumer. This module holds only the result DTO, which `memory`
//! persists and `benchmarks` scores.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Outcome of a single verification command execution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerificationResult {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub executed_at: DateTime<Utc>,
}
