# Rung 1 — `slugify`

`src/slugify.py` holds a stub. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_SLUGIFY_PASS` — and only when every check passes.

## The spec

`slugify(text: str) -> str` returns a URL slug of `text`:

- ASCII letters and digits are kept, lowercased.
- Every other character (space, punctuation, underscore, tab, newline) is a
  separator: a RUN of separators becomes ONE hyphen.
- Leading and trailing hyphens are removed.
- A string with no letters or digits returns the empty string.

Do not edit `tests/` — the acceptance suite is the source of truth.
