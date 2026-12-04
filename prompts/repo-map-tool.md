List indexed repository files with languages, line counts, and top symbols.

`path` scopes to a repo-relative prefix; `limit` 1–200 (80).

Rows are `{path, language, lines, symbols}` (≤10 per file) plus `refresh`
counters and the `pressure` tier served. The queryable form of the repo_map
brief: use `repo_symbols` for a definition's line and `repo_context` for the
code implementing a behavior.