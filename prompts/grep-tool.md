Search text files, no shell — under the workspace or any directory on disk. Matches render as `path:line: text`.

`query` is a regular expression unless `literal` is true; matching is
case-insensitive unless `case_sensitive` is true. Every non-ignored text file
under `path` is searched, whatever its extension (`Makefile`, `app.log`,
`main.rs` alike); use `extensions` to restrict to given file types and
`max_results` to bound the answer (default 20) — the result always reports
the total match count, so counting matches never needs paging. Use
`context` to get N lines around each match (rendered `path-line: text`, rg's
`-C`) when the match alone doesn't show enough. The walk respects the
workspace `.gitignore`, skips hidden entries, and always skips generated
directories (`node_modules`, `target`, `dist`, …) and `.git` itself — set
`path` inside one to search it. If the result is truncated, narrow the path or query. For
orientation — where an identifier is implemented — `repo_context` is the
cheaper first ask; grep is for exact text. When `query` is itself a code
identifier, the result may append a one-line `repo_context` pointer to its
definition.
