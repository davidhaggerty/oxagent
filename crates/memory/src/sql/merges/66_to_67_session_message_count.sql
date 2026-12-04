-- v67: denormalized per-session message counter. List views derived a
-- session's message count with a correlated `COUNT(*)` over `messages` — an
-- O(rows-in-session) scan per session per refresh; a stored column makes the
-- read O(1). Non-destructive: one added column plus a one-time backfill from
-- the rows themselves, so an upgraded database is exactly as correct as a
-- fresh one. The backfill is idempotent (it recomputes from `messages`
-- rather than adjusting a stored value), so the merge replays safely.
ALTER TABLE sessions ADD COLUMN message_count INTEGER NOT NULL DEFAULT 0;

UPDATE sessions
SET message_count = (
    SELECT COUNT(*) FROM messages WHERE messages.session_id = sessions.id
);
