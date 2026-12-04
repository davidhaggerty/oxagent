Apply one Small Brain child's captured changes to the main workspace by cherry-picking its isolated commit.

Use this only when the user explicitly asks to persist a child's work, such as "apply child 2" or "keep the winner". Never apply automatically: compare and report child results first.

- `child_index` is the 1-based index from the `swarm_spawn` result's `artifact.child_index`.
- The host resolves the commit from the run. Do not invent a git ref.
- The operation refuses dirty workspaces, moved HEADs, children without captured changes, and conflicts.
