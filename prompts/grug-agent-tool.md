Run ONE subagent: a bounded, self-contained task in a fresh context.

Shape: one bounded task → this tool. Two or more INDEPENDENT tasks → one `swarm_spawn` call so they run concurrently. Dependent tasks → sequence them: here, or as blocking calls. Never split dependent work across a wave.

The prompt must be self-contained — the child sees none of this conversation: goal, constraints, verification ("done when …"). The child's base is this session's effective workspace (its project root when set); naming another directory in the prompt moves neither the base nor where the work integrates.

- `access`: `read_only` (default) — real workspace, no writes. `workspace_write` — isolated worktree; land via `swarm_apply`. `full_access` — ONE synchronous child on this tree, operator-armed only, never retried after a refusal.
- `agent`: a roster profile or agent type; omit to rotate.
- `background`: detached by default for a read-only or isolated-write child — the result arrives as a system note. `full_access` and `worktree: false` always run synchronously: they edit this tree. `background: false` only when your next step needs the result.
- `resume`: continue one interrupted child.
- `worktree: false` (direct-writes arm only) runs ONE synchronous child here; /undo reverts it.

A rejection is a policy answer: switch to an image it can reach — read-only, isolated `workspace_write` landed via `swarm_apply`, or this context. An isolated child cannot write an arbitrary real-tree path.
