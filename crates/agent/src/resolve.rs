//! Agent-name resolution helpers: normalizing shorthand keys and collapsing a
//! list of matches into a unique result (or an ambiguity error). The
//! `AgentPool` resolution methods in [`crate::fleet`] call into these.

use shared::error::{Error, Result};

/// Normalize an agent identifier for matching: lowercase and strip `-`, `_`,
/// and spaces so `Qwen-0.5B`, `qwen_0.5b`, and `qwen 0.5b` all match.
pub(super) fn normalize_agent_match_key(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .replace(['-', '_'], "")
        .replace(" ", "")
}

/// Collapse candidate matches into `Ok(Some(id))` (unique), `Ok(None)` (none),
/// or `Err` (ambiguous). `requested` is the original input, surfaced in the
/// ambiguity message so the user can see what collided.
pub(super) fn unique_match(matches: Vec<String>, requested: &str) -> Result<Option<String>> {
    match matches.as_slice() {
        [] => Ok(None),
        [resolved] => Ok(Some(resolved.clone())),
        _ => Err(Error::Agent(format!(
            "Ambiguous agent '{}'; matches: {}",
            requested,
            matches.join(", ")
        ))),
    }
}
