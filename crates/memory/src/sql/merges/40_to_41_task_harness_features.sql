ALTER TABLE benchmark_tasks ADD COLUMN harness_features_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(harness_features_json))
