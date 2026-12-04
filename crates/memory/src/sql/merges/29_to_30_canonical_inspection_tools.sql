UPDATE benchmark_tasks
SET allowed_tools_json = COALESCE(
    (
        SELECT json_group_array(expanded.value)
        FROM json_each(benchmark_tasks.allowed_tools_json) AS original
        JOIN json_each(
            CASE original.value
                WHEN 'workspace' THEN '["read","grep","glob"]'
                WHEN 'workspace.read' THEN '["read"]'
                WHEN 'workspace_read' THEN '["read"]'
                WHEN 'workspace.list' THEN '["glob"]'
                WHEN 'workspace_list' THEN '["glob"]'
                WHEN 'workspace.search' THEN '["grep"]'
                WHEN 'workspace_search' THEN '["grep"]'
                ELSE json_array(original.value)
            END
        ) AS expanded
        ORDER BY original.key, expanded.key
    ),
    '[]'
)
WHERE EXISTS (
    SELECT 1
    FROM json_each(benchmark_tasks.allowed_tools_json)
    WHERE value IN (
        'workspace', 'workspace.read', 'workspace_read',
        'workspace.list', 'workspace_list',
        'workspace.search', 'workspace_search'
    )
);

DELETE FROM prompt_assets WHERE id = 'runtime/workspace-tool' AND built_in = 1;
