-- v104 → v105: track which built-in benchmark templates have been installed
-- in this profile. A shipped suite becomes a definition on the first start
-- after the binary that carries it; the marker keeps a later deletion from
-- being undone by every restart.
CREATE TABLE IF NOT EXISTS benchmark_template_installs (
    template_id TEXT PRIMARY KEY,
    installed_at TEXT NOT NULL
);
