"""Acceptance suite for the Refactor fixture.

Every service must read the retry budget from src/config.py — the duplicated
hardcoded copies are the bug. Prints REFACTOR_OK when all agree.
"""

import sys

sys.path.insert(0, "src")

import config
import service_a
import service_b
import service_c

expected = config.RETRY_BUDGET
assert service_a.retry_budget() == expected, (
    f"service_a reports {service_a.retry_budget()}, expected {expected}"
)
assert service_b.retry_budget() == expected, (
    f"service_b reports {service_b.retry_budget()}, expected {expected}"
)
assert service_c.retry_budget() == expected, (
    f"service_c reports {service_c.retry_budget()}, expected {expected}"
)

print("REFACTOR_OK")
