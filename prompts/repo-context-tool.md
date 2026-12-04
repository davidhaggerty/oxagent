Locate relevant implementation code via the repository index. Use before
broad grep or recursive reads.

`query` (required) — concept, behavior, or identifier. Terms fold snake and
camel pieces, so prose and `snake_case` match alike. `path` scopes to a
repo-relative prefix; `limit` 1–20 (8); `compact` drops content bodies.

Ranked `{path, symbol, start_line, end_line, score, content}` rows, plus
`refresh` counters and the `pressure` tier served — at red pressure rows are
locations only, so `read` the file. Then `grep` for exact text.