-- v86 → v87: goal auto-resume counter. One data-preserving column on
-- session_goals: how many times the drain auto-resumed this goal from a
-- failure-threshold park (`[goal] auto_resume_max` bounds it; a completed
-- continuation resets it). DEFAULT 0 keeps every existing goal row
-- unchanged — an operator-parked goal stays parked.
ALTER TABLE session_goals
    ADD COLUMN auto_resume_count INTEGER NOT NULL DEFAULT 0
    CHECK (auto_resume_count >= 0);
