ALTER TABLE benchmark_tasks ADD COLUMN allow_tools_on_image_turns INTEGER NOT NULL DEFAULT 0 CHECK (allow_tools_on_image_turns IN (0, 1))
