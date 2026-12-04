# Rung 5 — `settle_ledger`

`src/ledger.py` holds a stub. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_LEDGER_PASS` — and only when every check passes.

## The spec

The module exposes three functions. **Every** rule below applies; the
acceptance suite checks each one.

**Amounts are decimal numbers.** A result is always a plain string with
exactly two decimal places — never exponent notation, never a leading `+`,
never more than two decimals. Rounding a tie goes to the **even** digit
(half to even): `0.005` is `0.00`, `0.015` is `0.02`, `0.125` is `0.12`.

### 1. `parse_amount(text) -> str`

- The input is a string; surrounding whitespace is ignored.
- An optional leading `+` or `-` is allowed.
- The digits come first; a fractional part is a `.` followed by one or
  more digits. `.5` and `5.` are **not** amounts.
- A fraction longer than two digits is rounded to two decimals, half to
  even.
- An amount with no fractional part gets `.00`.
- A zero is always `0.00` — never `-0.00`.
- Anything else (an empty string, letters, two signs, a sign in the
  middle, a thousands separator) raises `ValueError`.

### 2. `sum_amounts(amounts) -> str`

- The sum of the amounts, exactly, then rounded to two decimals, half to
  even.
- An empty list is `0.00`.
- A zero sum is `0.00` — never `-0.00`.
- A list that is not a list raises `ValueError`; an entry that is not a
  valid amount raises `ValueError`.

### 3. `allocate(total, weights) -> list[str]`

- Splits the total across the weights in proportion: a weight of `1`
  against a total weight of `4` takes a quarter. The weights need not sum
  to any particular number, and a weight is read as an exact decimal (it
  may carry more than two decimals).
- The total is parsed with the rules of `parse_amount`, so it is the
  rounded total that is split.
- Each part is its exact share of the total, rounded to two decimals, half
  to even.
- The parts add up to the rounded total **exactly**. When the rounded
  parts do not, the difference between the rounded total and their sum is
  added to the part with the **largest weight** — the earliest one wins a
  tie.
- A zero weight takes nothing. When the weights sum to zero, every part
  is `0.00`. With no weights at all the result is `[]`.
- A negative total is allowed; the correction is the same.
- A weight that is not a valid amount, or that is negative, raises
  `ValueError`; so does a total that is not a valid amount.

Do not edit `tests/` — the acceptance suite is the source of truth.
