Reach into the children you launched: correct one mid-flight, or stop it (or the whole wave) when it is going the wrong way.

Two actions:

- `action: "note"` (default) signs the message as the planner and posts it onto the wave board. Every child of the wave reads unread notes at its next iteration boundary, so a correction lands without restarting anyone. `child_index` prefixes the note with `@child N:` — the board is broadcast by design, so siblings see it too; write the target into the note when the instruction is for one worker.
- `action: "stop"` cancels the child run at 1-based `child_index`, or every live child when `child_index` is omitted. A stopped child ends as `cancelled`: its work stays in its own worktree, its session id is its `resume` handle, and the wave reports it like any other terminal child.

When to reach in: a child claims files that belong to a sibling, drifts off its contract, or is burning a long turn on a task you have decided to drop. Do not use it to nudge a child that is merely slow — detach-and-poll (`swarm_status`) is cheaper than interrupting work in progress.

Stopping is the narrow tool: stop one child rather than the wave when a single contract is wrong, and stop all only when the plan itself has changed.
