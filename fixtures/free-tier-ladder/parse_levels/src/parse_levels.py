"""Rung 3 — a log summarizer.

The stub returns an empty summary: every acceptance check that needs the
counts, the longest message or the first error fails until the function is
completed.
"""


def summarize(lines: list[str]) -> dict:
    """Summarize log lines.

    A log line is `LEVEL message`, where LEVEL is `INFO`, `WARN` or
    `ERROR`. A blank line, a line starting with `#`, and a line whose
    first word is not one of the three levels are ignored — they are not
    messages.

    Required semantics:
      - "info", "warn", "error": how many messages carry that level (0
        when the level never appears).
      - "longest": the longest message by character count; on a tie the
        first one in line order; the empty string when there is no
        message. The message is the rest of the line after the level,
        trimmed.
      - "first_error": the 1-based number of the line the first `ERROR`
        message is on, or 0 when there is none. Ignored lines still count
        towards that number.
    """
    return {"info": 0, "warn": 0, "error": 0, "longest": "", "first_error": 0}
