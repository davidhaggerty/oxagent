-- Provider profiles created before the long-horizon defaults were raised can
-- silently override the repository defaults after SQLite hydration. Migrate
-- only the known old defaults; deliberately configured values remain intact.
UPDATE provider_profiles
SET max_iterations = 64
WHERE max_iterations IN (24, 50);

UPDATE provider_profiles
SET max_history_window = 40
WHERE max_history_window = 20;
