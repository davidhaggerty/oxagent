Inspect the roster or one child. This turn's detached results arrive automatically between iterations. Don't poll: when out of independent work, yield without a tool call and the host waits within its budget.

Your own transcript is not a safe record of a delegated task: compaction rewrites it, and the spawn call's task body goes with it. The host keeps that record instead — every seat's exact first message, the iteration cap it enforces, and the child's recent activity. This tool reads it.

Use it three ways:

- **No arguments** — the roster. One entry per child this run launched: status, how long it has run, its clock (`none (unbounded)` unless the host armed one), its tool-call count, the task preview, and the last thing it did.
- **`child_index: N`** — the deep read. The complete first message that child received (worker persona, task, its iteration budget), the iteration cap and elapsed time, the clock the host enforces (or an explicit "no clock bounds this seat"), and its recent milestones. This is how you answer "what did I actually tell child 2, and what bounds does it run under?" without guessing.
- **`wait_seconds` (default 0, capped at 600)** — optional timed inspection. Return on the next start or finish, when no children remain in flight, or at the deadline.

The child's clock is distinct from the parent's model-turn watchdog. A child reporting `failed (deadline)` hit its own limit; report that distinction instead of repeating the same task.

The call **consumes** the updates it returns. Anything it shows you will not repeat as a system note at the next iteration boundary, so read the report rather than assuming it will come back.

Children that started send their session id — that is your `resume` handle if one is interrupted. Children that finished send the same compact digest the blocking wave form returns (status, final answer, changed files, artifact id for `swarm_apply`, token totals).

The roster spans every child the run launched, background or blocking, so a seat that already finished is still inspectable by `child_index`. An idle report ("no background children are running") with no roster means this run has launched nothing — do not poll it in a loop.

If an EARLIER planner turn on this session died while its children were working, those children are still running. They are not this turn's seats (their indexes belong to the turn that spawned them), so they render in their own block — "Still running from an earlier planner turn" — with their task and session. Do not respawn that work: it is live. Use this inspection to check its outcome; automatic delivery covers only this turn’s children.

The same block also carries **results that landed after this turn began**: a seat from an earlier turn that finished since you started renders under "Finished on an earlier planner turn" with the child's final answer. Those outcomes are yours now — report them, act on them, or resume one (`swarm_spawn { resume: [<session id>] }`) when there is more work on it.
