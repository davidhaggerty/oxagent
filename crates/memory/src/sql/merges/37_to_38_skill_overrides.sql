CREATE TABLE IF NOT EXISTS skill_overrides (
            scope      TEXT NOT NULL CHECK (scope IN ('bundled','user','workspace')),
            name       TEXT NOT NULL,
            enabled    INTEGER NOT NULL DEFAULT 1,
            updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (scope, name)
        )
