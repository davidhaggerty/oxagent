-- v85: message send provenance. `messages.origin` marks a user row that a
-- client sent as an automation (today: `continue` — the Continue button and
-- the retry fallback), so a transcript can render it as a nudge chip instead
-- of a bubble wearing the operator's words. Nullable and additive: NULL reads
-- as the operator's own send, so every pre-v85 row keeps its meaning and no
-- data moves. Index-free by contract — provenance is read with the row, never
-- filtered by.
ALTER TABLE messages ADD COLUMN origin TEXT;
