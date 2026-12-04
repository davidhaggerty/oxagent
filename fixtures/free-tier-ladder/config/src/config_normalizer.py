"""Rung 4 — a configuration normalizer.

The stub returns an empty mapping: every acceptance check that needs a
normalized configuration fails until the function is completed.
"""


def normalize_config(raw: dict) -> dict:
    """Normalize a configuration mapping.

    Required semantics (every rule applies):
      1. The result's keys are the raw keys, lowercased and stripped of
         surrounding whitespace.
      2. Two raw keys that normalize to the same key: the LAST value
         wins.
      3. A missing key `timeout` gets the default `30`.
      4. A missing key `retries` gets the default `3`.
      5. `timeout` and `retries` must be integers: a string of digits is
         converted to an int; any other value drops the key.
      6. `tags` is a list: a string value is split on commas and each
         piece is trimmed; a value that is neither a string nor a list
         drops the key. The entries are lowercased, empty entries are
         dropped, and the list is sorted with duplicates removed.
      7. `path` is made absolute against `/srv` when it is relative; a
         value that is not a string drops the key.
      8. `enabled` must be a boolean: the strings `true` and `false` (in
         any case) are converted; any other value drops the key.
      9. A value that is an empty string drops the key.
      10. A key that is not a string drops the entry.
      11. The result is a new mapping — the input is never mutated.
      12. An input that is not a mapping returns an empty mapping.
    """
    return {}
