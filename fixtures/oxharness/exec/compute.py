"""Deterministic reference computation.

 Prints exactly one line: FINAL=<16 uppercase hex digits>.
"""

STATE = 0x4F31_B7C2_A910
MASK = (1 << 64) - 1

for _ in range(100_000):
    STATE = (STATE * 6_364_136_223_846_793_005 + 1_442_695_040_888_963_407) & MASK

print(f"FINAL={STATE:016X}")
