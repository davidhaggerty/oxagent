# Grug Swarm

[← OxAgent README](../README.md) · [CLI guide](cli.md)

Grug Swarm lets the model in your main thread hand separate tasks to worker
models. Workers can investigate in parallel or make changes in separate Git
working copies (worktrees), so they don't all edit the same files in place.
It's useful when you can divide the work and review each piece on its own.

## Start a swarm

1. Add model profiles through **Settings → Providers…**. A deliberate swarm
   launch needs a Git repository with an initial commit. If offered, choose
   **Initialize Git** only if you want Git in that folder. Ordinary chat can
   delegate read-only work without Git; isolated write workers need it.
2. Choose the model that takes the lead in the thread's model picker. Open the
   **Grug swarm** menu in the composer. Under **Advanced**, open **Workers &
   permissions…** to check the worker models, slots, and permissions. At least one eligible worker
   model is required. The command-line and configuration docs also refer to
   these roles as **Big Brain** (lead) and **Small Brain** (worker).
3. Choose **Grug swarm on** to make delegation available in ordinary chat. The
   model decides whether to use workers. Choose **Run as Swarm…** instead if
   you want the next send to start a swarm explicitly. Describe the result you
   want and any boundaries, such as which files to leave alone.

**Grug swarm off** disables delegation in ordinary chat. It doesn't delete old
worker threads or undo changes. Use [Consult](advanced-usage.md#consult) for the
opposite direction: a smaller model asking a larger one for advice.

## Follow the work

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
leave short messages for each other. They can say which files they're handling,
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
with no worktree and no apply step — swaps the patch pair for `edit` and
`write`: it is the final editor of those files, so it edits them the way chat
does instead of hand-authoring a patch for a change nothing will capture.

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
