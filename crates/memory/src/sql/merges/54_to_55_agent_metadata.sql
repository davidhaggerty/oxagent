-- v54 → v55: OxAgent rename — platform session-metadata keys move from the
-- `oxmark.*` prefix to `oxagent.*` (the 0.4.0 changelog entry). Every
-- `oxmark.*` key in sessions.metadata_json was platform-scoped session state;
-- under the post-rename namespace rule (`oxagent` = platform, `oxmark` = eval)
-- they belong under the platform prefix. `oxmark.*` is now reserved for
-- eval-scoped keys and is empty after this migration.
--
-- Rule applied uniformly to all 21 keys: **`oxagent.*` wins on collision** —
-- if the target key is absent and the source is present, the source moves;
-- then the source is removed either way. (Only `project_root` actually
-- collides today: the gateway's `oxagent.project_root` write path coexisted
-- with the older `oxmark.project_root` one.) The `sessions.hidden` generated
-- column is untouched — its `oxagent.hidden` key never moved.
--
-- Fidelity: values move verbatim — booleans included. `json_extract` maps
-- JSON true/false onto SQL 1/0 (SQL has no BOOLEAN), so a plain
-- `json_object(k, json_extract(...))` would silently coerce every boolean
-- override into a number the `as_bool()` readers read as false. Each value is
-- therefore re-typed from `json_type` before the move. Explicit JSON nulls
-- move as nulls (semantically absent to every reader) via the same
-- json_type-guarded WHERE, so no `oxmark.*` remnant survives whatever the
-- stored value was. The one statement per key also makes the merge idempotent:
-- a row already migrated matches no WHERE clause.
--
-- NOTE: this file deliberately keeps the legacy `oxmark.*` SOURCE spellings —
-- it is the one place in the tree where they are live data paths.


UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.approval_policy"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.approval_policy"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.approval_policy"') IS NULL
        THEN json_object('oxagent.approval_policy',
             CASE json_type(metadata_json, '$."oxmark.approval_policy"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.approval_policy"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.approval_policy"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.compact_mode"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.compact_mode"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.compact_mode"') IS NULL
        THEN json_object('oxagent.compact_mode',
             CASE json_type(metadata_json, '$."oxmark.compact_mode"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.compact_mode"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.compact_mode"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.compaction"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.compaction"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.compaction"') IS NULL
        THEN json_object('oxagent.compaction',
             CASE json_type(metadata_json, '$."oxmark.compaction"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.compaction"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.compaction"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.forked_from"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.forked_from"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.forked_from"') IS NULL
        THEN json_object('oxagent.forked_from',
             CASE json_type(metadata_json, '$."oxmark.forked_from"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.forked_from"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.forked_from"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.forked_from_title"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.forked_from_title"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.forked_from_title"') IS NULL
        THEN json_object('oxagent.forked_from_title',
             CASE json_type(metadata_json, '$."oxmark.forked_from_title"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.forked_from_title"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.forked_from_title"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.max_history_window"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.max_history_window"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.max_history_window"') IS NULL
        THEN json_object('oxagent.max_history_window',
             CASE json_type(metadata_json, '$."oxmark.max_history_window"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.max_history_window"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.max_history_window"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.max_tool_output_chars"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.max_tool_output_chars"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.max_tool_output_chars"') IS NULL
        THEN json_object('oxagent.max_tool_output_chars',
             CASE json_type(metadata_json, '$."oxmark.max_tool_output_chars"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.max_tool_output_chars"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.max_tool_output_chars"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.objective"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.objective"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.objective"') IS NULL
        THEN json_object('oxagent.objective',
             CASE json_type(metadata_json, '$."oxmark.objective"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.objective"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.objective"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.objective_locked"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.objective_locked"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.objective_locked"') IS NULL
        THEN json_object('oxagent.objective_locked',
             CASE json_type(metadata_json, '$."oxmark.objective_locked"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.objective_locked"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.objective_locked"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.plan_mode"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.plan_mode"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.plan_mode"') IS NULL
        THEN json_object('oxagent.plan_mode',
             CASE json_type(metadata_json, '$."oxmark.plan_mode"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.plan_mode"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.plan_mode"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.project_root"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.project_root"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.project_root"') IS NULL
        THEN json_object('oxagent.project_root',
             CASE json_type(metadata_json, '$."oxmark.project_root"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.project_root"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.project_root"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.recovery_profile"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.recovery_profile"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.recovery_profile"') IS NULL
        THEN json_object('oxagent.recovery_profile',
             CASE json_type(metadata_json, '$."oxmark.recovery_profile"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.recovery_profile"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.recovery_profile"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.route_next"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.route_next"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.route_next"') IS NULL
        THEN json_object('oxagent.route_next',
             CASE json_type(metadata_json, '$."oxmark.route_next"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.route_next"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.route_next"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.sandbox_mode"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.sandbox_mode"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.sandbox_mode"') IS NULL
        THEN json_object('oxagent.sandbox_mode',
             CASE json_type(metadata_json, '$."oxmark.sandbox_mode"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.sandbox_mode"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.sandbox_mode"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.send_reasoning_in_history"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.send_reasoning_in_history"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.send_reasoning_in_history"') IS NULL
        THEN json_object('oxagent.send_reasoning_in_history',
             CASE json_type(metadata_json, '$."oxmark.send_reasoning_in_history"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.send_reasoning_in_history"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.send_reasoning_in_history"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.swarm_tools"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.swarm_tools"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.swarm_tools"') IS NULL
        THEN json_object('oxagent.swarm_tools',
             CASE json_type(metadata_json, '$."oxmark.swarm_tools"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.swarm_tools"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.swarm_tools"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.system_prompt"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.system_prompt"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.system_prompt"') IS NULL
        THEN json_object('oxagent.system_prompt',
             CASE json_type(metadata_json, '$."oxmark.system_prompt"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.system_prompt"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.system_prompt"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.temperature"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.temperature"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.temperature"') IS NULL
        THEN json_object('oxagent.temperature',
             CASE json_type(metadata_json, '$."oxmark.temperature"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.temperature"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.temperature"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.title_at_messages"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.title_at_messages"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.title_at_messages"') IS NULL
        THEN json_object('oxagent.title_at_messages',
             CASE json_type(metadata_json, '$."oxmark.title_at_messages"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.title_at_messages"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.title_at_messages"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.title_auto"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.title_auto"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.title_auto"') IS NULL
        THEN json_object('oxagent.title_auto',
             CASE json_type(metadata_json, '$."oxmark.title_auto"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.title_auto"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.title_auto"') IS NOT NULL;

UPDATE sessions
SET metadata_json = json_patch(
    json_remove(metadata_json, '$."oxmark.todos"'),
    CASE
        WHEN json_type(metadata_json, '$."oxmark.todos"') IS NOT NULL
         AND json_type(metadata_json, '$."oxagent.todos"') IS NULL
        THEN json_object('oxagent.todos',
             CASE json_type(metadata_json, '$."oxmark.todos"')
                 WHEN 'true' THEN json('true')
                 WHEN 'false' THEN json('false')
                 ELSE json_extract(metadata_json, '$."oxmark.todos"')
             END)
        ELSE '{}'
    END
)
WHERE json_type(metadata_json, '$."oxmark.todos"') IS NOT NULL;
