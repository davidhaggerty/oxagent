-- v101 → v102: record who owns a swarm run row's terminal transition.
--
-- A chat turn's wave and a gateway launch can mint the same run id, and the
-- launch's `finalize_swarm_run` owns the rollup write into `result_json`. A
-- settle from the delegating run therefore needs to know which rows it may
-- touch. `launch` is the default so every existing row keeps today's behavior
-- (only the launch ceremony finalizes it); rows the orchestrator creates for a
-- delegating run are stamped `delegated` at creation.
ALTER TABLE swarm_runs ADD COLUMN origin TEXT NOT NULL DEFAULT 'launch'
    CHECK (origin IN ('launch', 'delegated'));
