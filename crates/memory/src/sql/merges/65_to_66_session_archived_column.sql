-- v66: archived state on `sessions` — a virtual generated column over the
-- `oxagent.archived` metadata key (the v48 `hidden` pattern), so list views
-- push the archived filter into SQL instead of building every row and
-- dropping archived ones in Rust. Virtual: no table rewrite, no storage.
ALTER TABLE sessions ADD COLUMN archived INTEGER GENERATED ALWAYS AS (
    COALESCE(json_extract(metadata_json, '$."oxagent.archived"') = 1, 0)
) VIRTUAL;
