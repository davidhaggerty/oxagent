-- v93 → v94: an operator-parked latch on the session work worker. A stop
-- (composer Stop, board Cancel) parks the worker so the next pending
-- checklist item and the schedule cadence hold until an explicit arm —
-- `auto_run` alone cannot tell "parked by the operator" from "never armed".
-- Additive with default 0: every existing worker reads un-parked.
ALTER TABLE session_worker_state ADD COLUMN paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1));
