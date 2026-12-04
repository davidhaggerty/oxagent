## Summary

What this PR does and why. Reference any audit tasks / findings it resolves
(e.g. `TASK-012`, `RELIABILITY-003`).

## Changes

- Bullet list of the concrete changes, one per area.
- Call out anything risky or out of scope.

## Testing

- [ ] `cargo fmt --all`
- [ ] `cargo check --workspace`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `npm test` (if the desktop app changed)
- [ ] `bash scripts/check-agents-md-size.sh`
- [ ] `bash scripts/check-comments.sh`
- [ ] `bash scripts/check-architecture.sh --enforce all` (if the dependency
      spine or gateway/runtime boundary changed)
- [ ] `bash scripts/bump-version.sh --check` (after the patch bump)
- Describe any manual verification performed.
