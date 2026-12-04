-- v64 → v65: bounded verifier outage (goal mode).
--
-- One new non-destructive column on session_goals:
--   consecutive_verifier_failures  consecutive completion-verifier
--                                  infrastructure failures; the goal drain
--                                  auto-pauses the goal when it crosses the
--                                  failure threshold, so a dead verifier
--                                  model cannot spin paid no-op continuations
--                                  indefinitely (a 404ing small-brain
--                                  slug re-fired the loop every drain tick).
--
-- Existing goal rows start at zero — no verifier failures observed yet.

ALTER TABLE session_goals
    ADD COLUMN consecutive_verifier_failures INTEGER NOT NULL DEFAULT 0
        CHECK (consecutive_verifier_failures >= 0);
