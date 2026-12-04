# Rung 3 — `parse_levels`

`src/parse_levels.py` holds a stub. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_PARSELOG_PASS` — and only when every check passes.

## The spec

`summarize(lines: list[str]) -> dict` summarizes log lines.

A log line is `LEVEL message`, where LEVEL is `INFO`, `WARN` or `ERROR`.
A blank line, a line starting with `#`, and a line whose first word is not
one of the three levels are ignored — they are not messages.

The result holds:

- `info`, `warn`, `error`: how many messages carry that level (0 when the
  level never appears).
- `longest`: the longest message by character count; on a tie the first
  one in line order; the empty string when there is no message. The
  message is the rest of the line after the level, trimmed.
- `first_error`: the 1-based number of the line the first `ERROR` message
  is on, or 0 when there is none. Ignored lines still count towards that
  number.

Do not edit `tests/` — the acceptance suite is the source of truth.
