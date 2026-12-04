-- v71 → v72: the `process_exec` description carries the advisory
-- canonical-tools steer, so the seeded redirect-asset row has no runtime
-- consumer. Runtime-owned seed row only: `built_in = 1` keeps any
-- operator-authored row with the same id.
DELETE FROM prompt_assets
WHERE id = 'runtime/process-exec-canonical-inspection' AND built_in = 1;
