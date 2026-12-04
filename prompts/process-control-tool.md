Check on, wait for, or stop a background job that `process_exec` launched
with `background: true`. `job_id` is the `bj_…` id the launch result named.

- `status` is instant and read-only: state (`running`, `exited`, `killed`,
  `timeout`, `failed`), exit code, elapsed time, kill-at deadline, and the
  spool path.
- `wait` blocks up to `timeout_seconds` (hard cap 120) for a terminal state,
  then returns the same payload. Read-only calls in the same response run
  beside it, so put the reads you already need in that response rather than
  watching the clock; with nothing else to do, `status` is the cheaper look and
  a finished job's notice arrives at a turn boundary anyway.
- `kill` terminates the job's whole process group. It is always permitted
  for jobs this session owns — killing our own child is risk-reducing — and
  never asks for approval.

The job's output never appears in this result: `read` the spool path the
launch result (and every status payload) names. A finished job also sends a
one-line completion notice at the next turn boundary unless a `wait` or
`kill` already delivered its outcome.
