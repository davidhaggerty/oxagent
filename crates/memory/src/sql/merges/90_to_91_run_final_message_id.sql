-- v90 → v91: `agent_runs.final_message_id` — the assistant message row holding
-- this run's answer, so a transcript can hang the run's own cost line
-- under the turn it belongs to instead of inferring the pair from ordering
-- (which misattributes every later turn once a run ends without an answer).
-- Additive and nullable; existing rows keep NULL, which renders as no line.
ALTER TABLE agent_runs ADD COLUMN final_message_id INTEGER;
