-- v61 → v62: durable thinking audit on runs — the effective outbound
-- reasoning effort + wire style a run shipped, resolved from its provider at
-- run start (profile/connection default shadowed by the session override).
-- NULL reasoning_effort = nothing was configured or overridden, so nothing
-- was emitted; NULL thinking_style = the provider exposes no thinking state
-- (or the row predates the stamp). Non-destructive: two nullable columns.
ALTER TABLE agent_runs ADD COLUMN reasoning_effort TEXT;
ALTER TABLE agent_runs ADD COLUMN thinking_style TEXT;
