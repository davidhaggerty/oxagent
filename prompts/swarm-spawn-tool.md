Fan out one wave of tasks to Small Brain specialist agents, each on its own isolated git worktree.

The host assigns each task to a worker slot and a Small Brain profile. Do not choose the specialist. Each task must be a focused, already-decomposed unit of work, not a multi-step epic — two independent tasks already justify a wave, and prefer another wave over a fat first wave. A task body over the character cap (8000 by default) is rejected at the tool boundary: split it.

Every child branches from THIS session's effective workspace (its project root when one is set), and its work integrates back there. Naming another directory or worktree inside a task body does not move a child's base or its integration target — the contract describes the work, the harness owns the tree.

Write each task as a contract, not a transcript: the goal, the interfaces siblings depend on (paths, export names, shared config keys), the verification command ("done when …"), and hard constraints. Do not dictate implementation — internal design is the worker's judgment inside that contract.

- `tasks` is a non-empty list with no more entries than the available worker slots — that is one wave's concurrency, not a cap on total work; run another wave with the next `wave_index`.
- Every task body must be distinct — two identical bodies are rejected at the tool boundary, because duplicated children double the work and collide when they apply.
- When the tasks differ only in their subject (audit these 8 modules, review these 10 files), prefer the homogeneous batch: one `prompt_template` containing the `{{item}}` marker plus an `items` array — the harness expands one child per item. `access` (default `read_only`) applies to the whole batch. Cheaper than N full task bodies, which re-bill the planner transcript every turn.
- Each task has `task` text and an `access` level: `workspace_write` when it must produce or edit files; `read_only` when it only investigates, audits, or compares.
- `wave_index` is optional and 1-based; number explicit waves so later waves can build on earlier results.
- `background` defaults to **true**: the wave launches detached, `swarm_spawn`
  returns the child manifest immediately, and each child's result arrives as a
  system note when it finishes — so you keep working (draft the synthesis, plan
  the next wave, read what is still unread) while it runs. Pass
  `background: false` only when your very next step needs that wave's results;
  a blocking wave waits inline without a wall-clock deadline. Background
  children keep running even if the parent stops waiting.
- `swarm_status {wait_seconds}` rechecks detached waves on demand: it reports
  the in-flight count and any freshly finished child digests, waiting up to
  `wait_seconds` (cap 600) and returning as soon as something reports. Use it
  when you are out of independent work and waiting on a wave. It **consumes**
  what it returns — those updates will not repeat as system notes.
- `resume` is a list of unfinished child session ids (an earlier wave's `resume_hint` lines carry them). Each is validated before anything spawns — it must exist, be a child of this swarm's session, and have no run in flight; a bad id is a clear error naming the id. A resumed child continues its own conversation (its transcript carries the original contract and its progress) on its prior worktree when that survived, a fresh one otherwise — do not restate its task. Resumes count against the same worker slots and may be combined with new `tasks` in one call.

The result contains a compact summary per child in input order: status, final answer (one line from wave 2 on), changed files, artifact id and commit for `swarm_apply`, token totals, and a tool-name/count breakdown. A child that did not finish also carries a `resume_hint` with its session id — that id is your `resume` input for a later wave. The full per-step trajectory remains in each child's flight receipt.
