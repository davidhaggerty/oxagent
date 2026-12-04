//! Shared test-only assertions and builders for the agent crate's own
//! tests. Compiled only under `#[cfg(test)]` — never part of the crate's
//! public surface.

use tools::ToolSchema;

/// The distilled one-line `short_description` is the model-facing tool
/// index's contract: present, non-empty, strictly shorter than the full
/// description, and a single line.
pub(crate) fn assert_schema_has_short_description(schema: &ToolSchema) {
    let short = schema.short_description.expect("missing short_description");
    assert!(!short.is_empty());
    assert!(short.len() < schema.description.len());
    assert_eq!(short.lines().count(), 1);
}
