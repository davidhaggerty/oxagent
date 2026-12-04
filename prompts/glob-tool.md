Find files and directories by glob pattern — under the workspace or any directory on disk.

`*` matches within one path segment, `**` crosses directories, and `?`
matches one character (`src/**/*.rs`, `Cargo.toml`); `path` optionally
scopes the walk. Results are capped at `max_results` (default 500) and
report truncation — narrow the pattern then. The walk respects the workspace
`.gitignore`, skips hidden entries unless `include_hidden` is set, and always
skips generated directories (`node_modules`, `target`, `dist`, …) and `.git`
itself, with or without `include_hidden` — set `path` inside one to list it.
An empty workspace is empty: an entry-less result is the workspace's real
state, not a broken pattern. For "where does X live" symbol lookups,
`repo_context` ranks implementations; glob matches paths, not symbols.
