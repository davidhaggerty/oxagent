# Grug Swarm

[← OxAgent README](../README.md) · [CLI guide](cli.md)

Grug Swarm lets the model in your main thread hand separate tasks to worker
models. Workers can investigate in parallel or make changes in separate Git
working copies (worktrees), so they don't all edit the same files in place.
It's useful when you can divide the work and review each piece on its own.

## Start a swarm

1. Add at least one model through **Settings → Providers…**, open a project
   and select a chat. Pick the lead model in the composer.
2. Open the **Grug swarm** icon below the message box. It's icon-only when
   off. Choose **Grug swarm on** and look for that label beside the icon.
3. Send a task with independent parts. The lead decides whether to delegate.
   Check **Grug swarm → Show delegations** for worker activity.

For an explicit launch instead, choose **Grug swarm → Run as Swarm…** and
send one goal. A launch or an isolated write worker needs a Git repository
with an initial commit. Choose **Initialize Git** only if you want Git in that
folder. Read-only delegation in ordinary chat doesn't require Git.

## Set the chat default

In **Settings → Advanced**, set **Grug Swarm by default** to **On** or **Off**
(ships Off). New and existing chats on this gateway follow it on their next run.
Choosing On or Off in a thread pins that thread, even if it matches the current
default. Choose **Grug swarm → Use Settings default** to follow the gateway
again without changing worker choices. This does not start a swarm, change
permissions or affect benchmark cells or child workers.

**Grug swarm off** disables delegation in ordinary chat. It doesn't delete old
worker threads or undo changes. Use [Consult](advanced-usage.md#consult) for the
opposite direction: a smaller model asking a larger one for advice.

If delegation is unavailable, check [the swarm settings](config-reference.md#swarm).
The gateway setting `enabled` controls whether Grug is available at all;
`default_on` only sets the initial choice for chats without an override.

## Choose workers and permissions

Open **Grug swarm** to see the worker list. Pin models for this thread or
choose **Reset to defaults** to restore the default list. This is separate
from **Use Settings default**, which resets the thread's On/Off choice.
Any live profile can work. **Small Brain** marks preferred workers;
**Big Brain** is a preference for planner failover and Auto, not a requirement
for leading a swarm.

Under **Advanced**, open **Workers & permissions…** to review worker slots,
access and the **Wave budget**. This budget sets the global `[swarm] max_waves`
limit on numbered waves per run. The planner keeps the newest waves (up to
64 waves and 512 KiB); wide waves can push older entries out of that history.

## Worker limits

1. Open **Grug swarm → Advanced → Workers & permissions…**.
2. Set **Worker ceiling** to a whole number from the gateway's default worker
   count through 2,048. Choose **Save worker ceiling**. This changes the limit
   for new runs on this gateway, not the number of workers requested.
3. Set **Worker slots** for this thread and choose **Save**. For example, a
   ceiling of 1,500 allows a thread to request 1,200 slots. The shipped ceiling
   is 64 and the default is 3 slots. No TOML edit is required.

Start small. Slots are a limit, not a guarantee of simultaneous starts. By
default the first five can start together, then starts are spaced 700 ms
apart. Provider throttling can reduce concurrency further. Large waves can
multiply token costs, memory use and disk space for isolated Git worktrees.

## Follow the work

Workers get a short name such as **Priscilla**, **Meilin**, or **云雀**.
After 128 names, the next rotation adds a suffix such as **Priscilla-2**.
Wave workers and individual agents use separate name lists.

Background workers report automatically. If the lead model is busy, it sees
results between steps. If it has nothing else to do, the host can wait for the
next worker to finish without asking the model to check repeatedly. It needn't
wait for the slowest worker before using an earlier result.

The host can spend up to 20 minutes per run waiting at the final answer, subject
to the run's other limits. Workers still running after that can finish on their
own threads. Stopping the lead's wait doesn't stop the workers.

While a run has live workers, the thread's main pane is the **run view**: one
card per worker in its wave, with the lead model's own turn in a column beside
them. Each card shows the worker model, its latest tool calls, and its own
**Stop** and **Open thread**. The wave header counts how far along the wave is.
Choose **Transcript** to read the conversation without leaving the run.

The run view lasts only as long as the workers do: when the last one finishes,
the transcript returns and the cards stay in **Delegations**.

Open the **Delegations** window from any of these places:

- **Grug swarm → Show delegations** in the composer, including after you dismiss
  the worker strip or reopen a thread.
- **Details** on the delegated-worker strip, or **Show activity** on a launched
  Swarm card.
- The **worker count** on a live parent run in **Command Center**. It opens that
  thread and its Delegations window; Command Center stays the cross-thread overview.

Close the window with **×**, or use Escape or click outside when it is unpinned.
Pin it to keep it open while you work. **Dismiss** only hides the worker strip;
it doesn't stop children or erase their records.

**Open thread** on a card takes you to that worker’s messages and tools. A
reopened thread can recover saved worker cards with their last recorded status
and task preview when available. A saved record alone is not evidence of live
work. Consults are shown separately. Launch controls and wave notes belong to the
launch view, not the saved worker list.

![Worker cards and messages in the Wave channel](../assets/screenshots/swarm-board.png)

In a launched Swarm with **Shared wave channel** enabled, workers in the same batch (a *wave*) can
leave short messages for each other (up to 1,024 notes per wave, 4,000 characters each). They can say which files they're handling,
record a decision, or flag a blocker. On a live wave, write a note in the **Wave
channel** and choose **Post**. This goes to the workers without sending a new
chat turn to the lead model. The board also shows saved notes from finished waves.

**Stop** on a live worker card stops just that worker; **Stop swarm** stops the launched run.
Workers are not subject to the ordinary chat wall-clock deadline. Their model
or worker iteration limits still apply, and you can stop them yourself.

## Review worker changes

Use read-only access for research. Workers with write access can produce changes
in their own Git worktrees. The worker approval policy controls tool approvals;
it is separate from whether the lead can apply worker changes automatically.
Keep review in the loop if you want to see every patch before it lands.

When a worker card offers **Review**, open it to inspect the diff. Choose
**Apply changes** to bring the patch into the main workspace, or **Discard** if
you don't want it. Applying can be refused if the workspace has changed or the
patch conflicts. No patch is required from a worker assigned only to investigate.

For technical details, see [how delegation works](runtime-contracts.md#grug-swarm-hierarchical-delegation)
and the [`[swarm]` settings reference](config-reference.md#swarm). Use
`oxagent sessions swarm-board <session>` to read the channel from a terminal.

## What a worker can use

A worker's tool surface follows its seat, not the thread's. A read-only worker
gets investigation tools only — no `workspace_patch`, no `edit`, no `write`. A
worker with write access on its own worktree gets `read`, `grep`, `glob`,
`process_exec`, `process_control`, `todo`, the context and web tools, and the
patch pair (`workspace_patch`/`apply_patch`), because its output is a diff the
lead applies. A worker writing your **real** workspace — the full-access seat,
with no worktree and no apply step — keeps `workspace_patch`/`apply_patch` and
adds `edit` and `write`: it is the final editor of those files, so it can use
the same editing pair chat does while still having the patch pair available.

Every seat also carries the repo index (`repo_context`, `repo_symbols`,
`repo_map`) when `[agent.loop] repo_index` is on and the workspace is a Git
repository. The task is bounded, not the tree: without the index a worker
answers "where is this written" one `grep` at a time, and on a large repository
that walk is where its budget goes. Delegation tools (`swarm_*`, `consult`,
`grug_agent`) never ride a worker's surface.

## Child time limit

Open **Settings → Advanced → Swarm Settings → Child time limit (minutes)**.
The default is 60 minutes per execution attempt. This is independent of the
parent's model-turn watchdog. A rate-limit retry gets a fresh attempt, and
Stop remains available.
