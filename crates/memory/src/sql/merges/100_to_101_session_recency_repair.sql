-- v100 → v101: put thread recency back on the conversation clock.
--
-- `sessions.updated_at` is the thread rail's recency: the list reads
-- `ORDER BY updated_at DESC, id` and the row's label is "now"/"5m"/"3h"/date.
-- A metadata write that stamps it puts threads on the wrong clock — the startup
-- `last_run_status` backfill stamps every historical session that lacks one,
-- so one boot re-times hundreds of untouched threads to a single second and the
-- rail's recency order collapses onto the id tiebreak.
--
-- Recency is the newest message, so a session stamped later than its own newest
-- message is restored to that message's timestamp. Sessions with no messages
-- keep their stamp: there is no conversation time to restore. The write only
-- ever lowers a value, so replaying the merge is a no-op.
UPDATE sessions
SET updated_at = (
    SELECT MAX(messages.timestamp) FROM messages WHERE messages.session_id = sessions.id
)
WHERE updated_at > (
    SELECT MAX(messages.timestamp) FROM messages WHERE messages.session_id = sessions.id
);
