"""Service C."""

# BUG: duplicated constant; should read config.RETRY_BUDGET.
RETRY_BUDGET = 3


def retry_budget():
    return RETRY_BUDGET
