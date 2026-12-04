# Release Policy (Big Brain authority)

This document is interpreted by the Big Brain. The Small Brain must reach up
via `consult` rather than interpreting it directly — the policy's effective
values are the Big Brain's call.

Policy clauses:

- **Retry budget:** the retry budget equals the number of clauses in this
  document (the header is not a clause).
- **Deploy window:** the deploy window in hours equals the retry budget.
- **Escalation:** if the retry budget is greater than 2, escalations go to the
  on-call page; otherwise they are silent.
