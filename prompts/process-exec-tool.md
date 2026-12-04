Execute one workspace-scoped command. `command` is an executable name or a
file path (relative paths resolve against `working_dir`); `args` carries the
arguments — never repeat the executable. No shell syntax, pipes, or chaining.
`working_dir` for a workspace subdirectory or declared additional root.
`timeout_seconds` caps the foreground wait at 600; after a timeout, retry once
narrower, never unchanged. Overlong output is trimmed head-and-tail; the result
names the spooled full text — `read` that.

Prefer `read`/`grep`/`glob` for reads; this tool is for actions.

Confined scratch: use `$TMPDIR` or `os.tmpdir()`, not `/tmp`.

No network unless the command needs it: `network: true` asks (install, fetch,
dev server) — confirmed under `prompt`/`workspace`, refused under
`unattended`. A non-zero exit is a failed action: change the approach. The
default allowlist covers read-only inspection plus common build/test runners;
a task policy may add more.

`background: true` launches without blocking — same sandbox and admission —
returning a `bj_…` id and a spool path. Use it for anything slow (build, test,
clippy, install) and keep working: a foreground command blocks the turn it runs in.
`timeout_seconds` becomes the job's kill-at deadline. Collect with
`process_control`: `status` is instant, `wait` blocks (put the reads you
already need in the same response — they run beside it), `kill` stops one; a
finished job also sends a notice at a turn boundary.
