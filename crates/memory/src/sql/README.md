# `crates/memory/src/sql/` — layout

Two independent SQL assets live here, in two directories so the naming schemes
can never collide again:

## `merges/` — schema merge steps

One file per `SCHEMA_MERGES` entry in `crates/memory/src/sqlite/migrations.rs`, named
`<from>_to_<to>_<purpose>.sql`. Each file is a single forward migration run when
a database advances from `<from>` to `<to>` (e.g. `33_to_34_context_checkpoints.sql`
is the v33 → v34 step). The `from` version is the key in the `SCHEMA_MERGES`
array, so the file name and the array entry agree.

Every step in the chain (v15 → v51) lives as a file here; `SCHEMA_MERGES` holds
only the ordered `(from, include_str!)` pairs plus their explanatory comments.
New steps go here — never inline the SQL back into Rust source.

`28_to_29_prompt_assets_current_schema.sql` is the one special case: the v28 → v29
step has a variant applied when a v28 database already carries the current
`prompt_assets` table (`PROMPT_ASSETS_CURRENT_SCHEMA` in `sqlite/migrations.rs`) — it
re-creates the table idempotently instead of migrating `provider_profiles` columns.

The authoritative fresh-database schema is **not** here: it is
[`crates/memory/migrations/schema.sql`](../../migrations/schema.sql), versioned by
`SQLITE_SCHEMA_VERSION`.

## `queries/` — named-statement collections

Decade-prefixed files (`00_connection.sql` … `87_prompt_drafts.sql`) holding the
`-- name: <key>` blocks looked up via `sql_str(name)` / `sql(name, vars)`. Every
file is `include_str!`'d into the `SQLITE_QUERY_FILES` array in
`crates/memory/src/sqlite/queries.rs`, which is kept in numeric order. Block names
are unique across all files, so concatenation order carries no semantics — but
the array is sorted anyway so the reader sees the same order as the directory.

If a new collection is added, pick the next free decade prefix and insert the
`include_str!` in sorted position. If a new merge step is added, name the file
`<from>_to_<to>_<purpose>.sql` in `merges/`.
