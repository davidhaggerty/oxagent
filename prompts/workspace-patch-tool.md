Mutation-only workspace patch tool.

Use this tool only to create, update, or delete files. It does not support `operation`, `read`, `list`, or `search` fields; use `read`, `grep`, or `glob` for inspection.

The input is an `operations` array. Each operation uses `op: "create"`, `op: "update"`, or `op: "delete"`. `dry_run` is a JSON boolean, never a string. An update must include the exact `old_text` and the replacement `new_text`. Multiple sequential operations may target the same file; later updates see earlier updates in this request.

Updates first use exact matching. If exact text is absent, the tool may apply an unambiguous line-ending or multi-line indentation normalization. Ambiguous matches are rejected; do not use this as a substitute for reading the current file.
