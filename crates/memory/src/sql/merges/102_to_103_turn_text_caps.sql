-- NULL inherits the model profile or global OxLoop default.
ALTER TABLE provider_profiles ADD COLUMN turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000);
ALTER TABLE benchmark_tasks ADD COLUMN turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000);
