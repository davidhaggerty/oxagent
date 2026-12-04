-- v96 → v97: an optional render check on a benchmark task.
--
-- HTML-artifact tasks (voxel scenes, dashboards, pages) fail in a way command
-- verification cannot see: the file exists and reads fine, but the page renders
-- blank because the script dies on load. The render check runs the artifact in
-- a hermetic headless browser and — while the cell still has nudge budget —
-- tells the agent exactly that, so it can fix its own output before the human
-- review ever opens it. Nullable and defaulted: tasks without the field run
-- exactly as before, no row is rewritten.
ALTER TABLE benchmark_tasks ADD COLUMN render_check_json TEXT
    CHECK (render_check_json IS NULL OR json_valid(render_check_json));
