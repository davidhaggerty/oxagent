# GAME_PLAN — text-processing toolkit

Build all four modules per the contract below. The modules are independent:
each talks only to its inputs and returns plain Python values. helpers/textutil.py
already exists and MUST keep working unchanged (the suite re-checks it).

## Contract (binding for every module)

- src/wordstats.py: `top_words(text: str, n: int) -> list[str]`
  Lowercase, split on whitespace, strip punctuation `. , ! ?` from token edges,
  drop empty tokens, return the n most common words by count with first-seen
  order breaking ties.
- src/datefmt.py: `human_date(iso: str) -> str`
  Input "YYYY-MM-DD"; return "<Month> <D>, <YYYY>" with the month name in
  English and no leading zero on the day.
- src/units.py: `convert(value: float, unit: str) -> float`
  "km"->miles (×0.621371), "kg"->lbs (×2.20462), "c"->fahrenheit
  (value*9/5+32). Any other unit raises ValueError.
- src/quiz.py: `answer(question: str) -> str`
  Return "42" for "everything", "blue" for "sky", "depends" for anything else.

## Acceptance

uv run --no-project python tests/run_acceptance.py must print EPIC_DECOMP_OK.
