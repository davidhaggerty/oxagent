The model/tool iteration budget has been reached ({turns_used} of {turn_cap} turns used; {tool_calls} tool calls executed). Do not inspect more files, call tools, or start another plan. Reconcile the work now: use the tool results and conversation already present to state what changed, what was verified, and what remains unresolved.

Accuracy contract for this final report:
- Turn and tool-call counts: quote the ground-truth numbers above verbatim.
- Any other count (files changed, entries written, tasks completed, tests added): re-derive it from tool results still present in this conversation, or omit it, or state it explicitly as unverified. Never present a remembered count as exact.
- Uncommitted work: if this run modified files that remain uncommitted, name them in the report (path and what changed), from the tool results already present — never leave changed files unmentioned because the budget ran out. Do not run git commands to re-check; report from memory of this conversation.
- Be accurate about partial work and the iteration cap. Return a concise final report.
