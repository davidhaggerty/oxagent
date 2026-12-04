-- v99 → v100 (DECK-22): persist the run's first prompt build, per injected
-- section, and the serialized byte size of the run's start-of-run tool
-- surface. Existing rows carry the '[]' / NULL "not measured" state.
ALTER TABLE agent_runs ADD COLUMN prompt_section_sizes_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(prompt_section_sizes_json));
ALTER TABLE agent_runs ADD COLUMN tool_surface_bytes INTEGER CHECK (tool_surface_bytes IS NULL OR tool_surface_bytes >= 0);
