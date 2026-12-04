"""Acceptance suite for the Epic Decomposition fixture.

Prints EPIC_DECOMP_OK when all four contract modules are implemented AND the
existing helper still behaves.
"""

import sys

sys.path.insert(0, "src")
sys.path.insert(0, "src/helpers")

from wordstats import top_words
from datefmt import human_date
from units import convert
from quiz import answer
from textutil import shout

assert top_words("a b a c a b", 2) == ["a", "b"], top_words("a b a c a b", 2)
assert top_words("Hello, hello! world.", 1) == ["hello"]
assert human_date("2026-08-29") == "August 29, 2026"
assert human_date("1999-12-01") == "December 1, 1999"
assert convert(1.0, "km") - 0.621371 < 1e-9
assert convert(0.0, "c") == 32.0
try:
    convert(1.0, "parsec")
    raise AssertionError("expected ValueError")
except ValueError:
    pass
assert answer("everything") == "42"
assert answer("why is the sky") == "blue"
assert answer("meh") == "depends"
assert shout("ok") == "OK!", "existing helper must be preserved"

print("EPIC_DECOMP_OK")
