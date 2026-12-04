Find indexed symbol definitions by exact or partial name.

`query` (required) — case-insensitive; an exact hit outranks a partial one.
`path` scopes to a repo-relative prefix; `limit` 1–100 (30).

Rows are `{path, name, kind, line}` plus `refresh` counters and the `pressure`
tier served. `kind` is the language's definition keyword — SQL `-- name:`
markers, markdown headings, and TOML tables are indexed here too, because no
generic tool names them.