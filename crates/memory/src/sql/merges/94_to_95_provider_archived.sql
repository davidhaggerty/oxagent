-- v94 → v95: an archived latch on a provider profile.
--
-- A model the upstream retired (a free tier withdrawn, a slug dropped from the
-- catalog) should stop being offered without taking its history with it: the
-- runs, logs, and artifacts already recorded against the profile stay readable
-- because the row, its id, and its model string all survive. Additive and
-- defaulted, so every existing profile stays live and no row is rewritten.
ALTER TABLE provider_profiles ADD COLUMN archived INTEGER NOT NULL DEFAULT 0
    CHECK (archived IN (0, 1));
