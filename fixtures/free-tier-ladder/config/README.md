# Rung 4 — `normalize_config`

`src/config_normalizer.py` holds a stub. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_CONFIG_PASS` — and only when every check passes.

## The spec

`normalize_config(raw: dict) -> dict` normalizes a configuration mapping.
**Every** rule below applies; the acceptance suite checks each one.

1. The result's keys are the raw keys, lowercased and stripped of
   surrounding whitespace.
2. Two raw keys that normalize to the same key: the LAST value wins.
3. A missing key `timeout` gets the default `30`.
4. A missing key `retries` gets the default `3`.
5. `timeout` and `retries` must be integers: a string of digits is
   converted to an int; any other value drops the key.
6. `tags` is a list: a string value is split on commas and each piece is
   trimmed; a value that is neither a string nor a list drops the key. The
   entries are lowercased, empty entries are dropped, and the list is
   sorted with duplicates removed.
7. `path` is made absolute against `/srv` when it is relative; a value
   that is not a string drops the key.
8. `enabled` must be a boolean: the strings `true` and `false` (in any
   case) are converted; any other value drops the key.
9. A value that is an empty string drops the key.
10. A key that is not a string drops the entry.
11. The result is a new mapping — the input is never mutated.
12. An input that is not a mapping returns an empty mapping.

Do not edit `tests/` — the acceptance suite is the source of truth.
