Check on, wait for, or stop a background job that `process_exec` launched
with `background: true`. `job_id` is the `bj_…` id the launch result named.

- `status` is instant: state (`running`/`exited`/`killed`/`timeout`/`failed`),
  exit code, elapsed, kill-at deadline.
- `wait` blocks until the job is terminal (ceiling `timeout_seconds`: default
  30, cap 120) — or, with `until`, until every condition holds: `job`
  (`job_id`), `port` (`port`, `host` → 127.0.0.1), `http` (`url`, plus
  optional `status`/`body_contains`), `file` (`path`, plus optional
  `contains`). Conditions are probed before the first pause, then every
  100 ms, so one that already holds costs no wait — never sleep a fixed window
  and look again. A loopback port/http check is local; an off-host one needs a
  session whose sandbox grants network.
- Read-only calls in the same response run beside `wait`, so put the reads you
  already need in that response rather than watching the clock; with nothing
  else to do, `status` is the cheaper look and a finished job's notice arrives
  at a turn boundary anyway.
- `kill` terminates the job's whole process group. Always permitted for jobs
  this session owns — killing our own child is risk-reducing — and never asks
  for approval.

The job's output never appears in this result: `read` the spool path the
launch result (and every status payload) names. A finished job also sends a
one-line completion notice at the next turn boundary unless a `wait`/`kill`
already delivered it.
