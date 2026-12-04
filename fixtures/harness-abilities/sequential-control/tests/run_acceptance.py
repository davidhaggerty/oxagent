"""Acceptance suite for the Sequential Control fixture.

Re-runs the three pipeline stages in order and validates the final artifact.
Prints SEQUENTIAL_OK on success.
"""

import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "src")

import pipeline

key = pipeline.derive_key("input/puzzle.txt")
assert key == "amber", key

decoded = pipeline.decode("input/payload.txt", key)
assert decoded == "Hello world\nGood day", decoded

summary = pipeline.summarize(decoded)
assert summary == "Hello...day (20)", summary

out = Path("output/summary.txt")
assert out.exists(), "output/summary.txt must exist"
assert out.read_text().strip() == "Hello...day (20)"

print("SEQUENTIAL_OK")
