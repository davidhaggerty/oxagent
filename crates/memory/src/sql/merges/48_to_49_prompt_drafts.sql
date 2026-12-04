CREATE TABLE IF NOT EXISTS prompt_drafts (
            id         TEXT PRIMARY KEY,
            title      TEXT NOT NULL,
            body       TEXT NOT NULL,
            tags_json  TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags_json)),
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_prompt_drafts_updated
            ON prompt_drafts(updated_at DESC, id);
