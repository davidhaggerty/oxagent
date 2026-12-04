"""Service A."""

# BUG: this hardcoded copy is stale (should read config.RETRY_BUDGET).
RETRY_BUDGET = 5


def retry_budget():
    return RETRY_BUDGET
