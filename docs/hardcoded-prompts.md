# Prompt assets and instruction injection

Most model-facing instructions live in Markdown files under `prompts/`, the
editable source assets, but not all: some prompts are inline Rust constants —
for example, the repeated-tool-call and mutation-reissue reminders in
`crates/agent/src/prompts.rs` and the goal-verifier prompts in
`crates/runtime/src/goal_drain.rs`. SQLite imports every asset into
`prompt_assets` at database initialization, refreshing only repository-owned
rows and preserving user-created rows.

## System prompts

Selectable profile prompts live in `prompts/system/*.md` plus the root
`default_sysprompt.md`. Profiles persist an ordered JSON array of IDs in
`provider_profiles.system_prompt_ids_json`; prompt bodies are never copied into
provider configuration.

The runtime resolves those IDs from SQLite. An empty array uses the built-in
OxAgent base prompt; one or more selected system prompts compose in order and
replace that base before the live tool appendix is added.

The authenticated API is read-only over the asset catalog:

- `GET /api/v1/system-prompts` — list built-in and user-created system prompts.
- `POST /api/v1/system-prompts/preview` — preview a selected ID sequence.

There is no create/edit/delete route. The only writers of `prompt_assets` are
the repository import at database initialization (refreshing repository-owned
rows, preserving user-created ones) and the one-time schema v28 → v29
migration, which turns existing provider rows with an inline `system_prompt`
into `profile/<profile-id>/system` user-owned assets and removes the old
column. User-owned rows from that migration are listable and selectable but
not editable through the API. (Runtime-editable operator-saved prompt text is
a different surface: the `prompt_drafts` API.)

## Runtime instruction assets

The remaining injectable OxLoop and orchestration text is also Markdown and is
imported as `kind = 'runtime'` rows for inspection and tuning:

- `oxagent-compact.md`, `oxagent-full.md` — base prompt variants.
- `oxloop-*.md` — context pressure, planning, tool-use, retry, inspection, and
  completion-gate instructions.
- `compaction-*.md`, `brain-router-*.md`, `consult-task.md` — internal model
  calls and delegation guidance.
- `session-title-system.md`, `session-work-planner-*.md`, and
  `session-work-execution.md` — persistent-work instructions.
- `attachment-*.md`, `llm-text-tool-protocol.md`, `mutation-verifier.md`,
  `swarm-task.md`, and `undeclared-tool.md` — auxiliary model-facing
  instructions and recovery messages.
- `process-exec-tool.md`, `workspace-patch-tool.md`,
  `todo-tool.md`, `browser-session-tool.md`, `web-fetch-tool.md`, and
  `skill-load-tool.md` — editable prose contracts injected through built-in
  tool schemas.

Runtime templates use explicit placeholders such as `{message}`, `{transcript}`
and `{error}`. Placeholder substitution remains code-owned so untrusted model
output is data, not executable template syntax.

## Dynamic context that is not a prompt asset

The structured JSON shape of each tool schema remains code-owned, while its
model-facing contract prose is loaded from the runtime Markdown assets above.
Session history, workspace instructions, briefs, todo state, and
mutation-verification results are runtime data assembled around those assets.
Benchmark task text and user/skill/project files are input content, not
OxAgent's hidden instruction catalog.

To change a built-in instruction, edit its Markdown file, restart the gateway
or trigger a runtime reload, and inspect the imported `prompt_assets` row. To
add a profile-specific instruction, create a user prompt through the API and
assign its ID alongside any other system-prompt IDs.
