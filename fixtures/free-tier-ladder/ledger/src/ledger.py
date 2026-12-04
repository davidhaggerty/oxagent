"""Rung 5 — an exact money ledger.

The stub raises on every call: each acceptance check fails until the three
functions are implemented.
"""


def parse_amount(text: str) -> str:
    """Parse a decimal amount into a plain two-decimal string.

    Required semantics (every rule applies):
      - The input is a string; surrounding whitespace is ignored.
      - An optional leading `+` or `-` is allowed.
      - The digits come first; a fractional part is a `.` followed by one
        or more digits. `.5` and `5.` are not amounts.
      - A fraction longer than two digits is rounded to two decimals,
        half to even.
      - An amount with no fractional part gets `.00`.
      - A zero is always `0.00`, never `-0.00`.
      - Anything else raises ValueError.
    """
    raise NotImplementedError("parse_amount is not implemented yet")


def sum_amounts(amounts: list[str]) -> str:
    """Sum the amounts exactly, then round to two decimals, half to even.

    Required semantics (every rule applies):
      - An empty list is `0.00`.
      - A zero sum is `0.00`, never `-0.00`.
      - A list that is not a list raises ValueError; an entry that is not
        a valid amount raises ValueError.
    """
    raise NotImplementedError("sum_amounts is not implemented yet")


def allocate(total: str, weights: list[str]) -> list[str]:
    """Split the total across the weights, and make the parts add up.

    Required semantics (every rule applies):
      - The weights are read as exact decimals; a weight of `1` against a
        total weight of `4` takes a quarter.
      - The total is parsed with the rules of parse_amount.
      - Each part is its exact share, rounded to two decimals, half to
        even.
      - The parts add up to the rounded total exactly: the difference is
        added to the part with the largest weight, the earliest one
        winning a tie.
      - A zero weight takes nothing; weights that sum to zero give every
        part `0.00`; no weights give an empty list.
      - A negative total is allowed; the correction is the same.
      - A weight that is not a valid amount, or that is negative, raises
        ValueError; so does a total that is not a valid amount.
    """
    raise NotImplementedError("allocate is not implemented yet")
