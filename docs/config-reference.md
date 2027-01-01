# Config reference

Settings, defaults, and examples for OxAgent. The repository's
[`oxagent.toml`](../oxagent.toml) shows one possible configuration; OxAgent does
not load it automatically. Desktop setup starts in **Settings → Providers…**.
CLI setup starts with `oxagent onboard`. The default profile lives at:

| Platform | Default config |
| --- | --- |
| macOS | `~/Library/Application Support/oxagent/config.toml` |
| Linux | `~/.config/oxagent/config.toml` |
| Windows | `%APPDATA%\oxagent\config.toml` |

`OXAGENT_CONFIG_DIR` overrides the directory. Unknown keys are rejected at
load, so a typo fails loudly instead of silently doing nothing. Edits are live:
the gateway watches its own `config.toml` and applies them without a restart.

## `[gateway]`

| Key | Default | Notes |
| --- | --- | --- |
| `port` | `18789` | Plain HTTP listener. |
| `bind` | `127.0.0.1` | Non-loopback binds require explicit auth. |
| `allowed_hosts` | `[]` | Extra Host names accepted beyond loopback/IP literals. |
| `web_ui` | Unset (follows pairing) | If a browser bundle is embedded, serve it while pairing is armed or an unexpired, unrevoked device exists. `true` always serves it; `false` never serves it. Does not change API authorization. |

`allowed_hosts` is the DNS-rebinding wall: a request whose `Host` (and, when
sent, `Origin`) names anything else is refused before auth. Local clients dial
loopback and the pairing QR dials IP literals, so the empty default changes
nothing; add a name only when a real client reaches the gateway by hostname (a
domain you front it with, a VPN's DNS name). Exact, case-insensitive, no
wildcards.

### Pairing

[Experimental device pairing](advanced-usage.md#pairing-and-network-access)
requires the other device to reach the gateway. The desktop's Pair a Device
sheet shows a QR only after you select **Arm Pairing**. No network discovery
or tunnel service is involved.

### HTTPS

`oxagent gateway cert` generates a self-signed pair (default `<config_dir>/certs/`)
covering localhost and every interface address, for a TLS-terminating front
(caddy/nginx) or a proxy you run yourself. To serve HTTPS from this process
instead, set `[gateway.tls]` — a second listener on `port` (default gateway port
+ 1) while the plain listener binds to loopback only. The pairing QR carries
the certificate's SHA-256 fingerprint for clients that support pinning;
ordinary browsers still use their normal certificate trust checks. Without
built-in TLS, a non-loopback bind logs a plaintext warning, not a startup
error. If you terminate TLS at a proxy, keep the plaintext backend private.

```toml
[gateway.tls]
cert = "/Users/you/Library/Application Support/oxagent/certs/gateway-cert.pem"
key = "/Users/you/Library/Application Support/oxagent/certs/gateway-key.pem"
port = 18790
```

### `[gateway.auth]`

No token set: the gateway generates a random per-boot token and publishes it
(mode 0600) to the `gateway-token` file next to this config — local clients pick
it up automatically. Set an explicit token only if other machines must reach the
gateway (required for non-loopback binds). The desktop supplies a managed
master token for its bundled gateway and rotates the desktop-minted token on
launch once it reaches 30 days old. Operator-configured tokens are not
rotated automatically. The Broadcast and Rotate Master Token controls can
write an explicit token; a token persisted in `[gateway.auth]` is not covered
by automatic file rotation.

```toml
[gateway.auth]
token = "my-explicit-secret"
```

### `[gateway.runtime]`

| Key | Default | Notes |
| --- | --- | --- |
| `background_refresh_seconds` | `60` | Background job refresh cadence. |
| `provider_health_refresh_seconds` | `60` | Provider health probe cadence. |
| `benchmark_default_samples` | `1` | Executions per task cell when a run doesn't pass `--samples`. |
| `inbox_max_attempts` | `5` | Queued-message retries before the queue parks it `failed`. |
| `inbox_retry_backoff_seconds` | `30` | Base wait, doubling per attempt, capped at 10 minutes. |
| `inbox_autonomous_attempt_multiplier` | `4` | Retry-budget multiplier for autonomous sessions; `1` disables. |

A queued message (a followup/steer sent while a run was live) is retried before
the queue parks it: a message that never runs is invisible to you *and* holds
the session's goal loop (`waiting on: pending operator input`). A parked row
keeps the message and offers Retry in the Inbox. Only launches that died back
off — one queued behind a live run fires as soon as that run clears.

## `[agent]`

| Key | Default | Notes |
| --- | --- | --- |
| `model` | `"auto"` | Model for the default agent. |
| `workspace` | — | Absolute scratch root. |
| `memory_path` | `~/.oxagent/memory.db` | SQLite database path (home dir; temp-dir fallback when no home). A configured relative path resolves against `agent.workspace`, not the config dir. |
| `max_iterations` | `1234` | Turn ceiling for the **default** agent. |
| `temperature` | `1.0` when omitted | `0.0` is the agentic-coding norm. |
| `max_history_window` | `40` | Messages replayed to the model. |
| `max_tool_output_chars` | `4000` | Wire cap per tool result (full output spools). |
| `compact_mode` | `false` | Aggressive compaction instead of full history. |
| `inline_images` | `true` | Send attachments as inline image parts. |
| `send_reasoning_in_history` | `true` | Re-send prior reasoning as part of context. |

The knobs that also exist as `[multi_agent.agents.<name>.behavior]` keys
(`max_iterations`, `max_history_window`, `max_tool_output_chars`,
`compact_mode`, `tool_use_policy`, `inline_images`, `system_prompt_ids`) are
**defaults**: selecting a profile replaces them wholesale with that profile's
`behavior` table.

**Which turn ceiling binds?** `[agent] max_iterations` and `[agent.loop]
max_turns` are the defaults a bare run reads; a selected profile replaces both
with its `behavior.max_iterations`, and every desktop/CLI session runs a
profile. Tuning either global key in a profile-driven config moves nothing a
session feels — set `behavior.max_iterations` on the profile instead.

`send_reasoning_in_history` keeps prior-turn reasoning in the next call (and
shows reasoning as its own context-usage slice). Disable it for a strict
provider that rejects `reasoning_content` on input, or to cut prompt cost on
long chats.

## `[agent.loop]`

| Key | Default | Notes |
| --- | --- | --- |
| `max_turns` | `200` | Loop budget an unprofiled run is built with. |
| `parallel_tool_call_width` | `4` | Concurrent independent reads per batch (1–4). Set to 1 for serial execution. Writes and uncertain commands run separately in order. Scored cells use 1. |
| `max_turn_seconds` | `1800` | Longest a model turn may go with **no model output**: every chunk that carries text, reasoning, or a tool call re-arms it, and local profiles get a ×3 base. A turn that keeps generating is never cut; only silence fails the attempt. |
| `turn_text_char_cap` | `1000000` | Retained UTF-8 bytes per answer or reasoning field. `0` uses the 8,000,000-byte host ceiling; other values must not exceed it. |
| `persona` | unset | Name of an operator persona injected as tier zero. |
| `post_run_hook` | unset | Sandboxed command after every terminal run. |
| `compression_threshold` | `0.8` | Prompt-pressure ratio that triggers compaction. |
| `protect_last_n` | `20` | Messages compaction never cuts. |
| `compaction_strategy` | `"llm"` | `llm`, `preview`, or `archive`. |
| `compaction_archive_retention` | `5` | Archives kept per session (`0` = unbounded). |
| `compaction_force_ratio` | `0.9` | Forced-compaction trigger; `0` restores nudge-only. |
| `nested_instruction_injection` | `true` | Inject the nearest `AGENTS.md` at the tool boundary. |
| `ancestor_instruction_files` | `true` | Repo-ancestor `AGENTS.md` tier (scored cells pin false). |
| `checkpoint_retention` | `200` | Checkpoint commits kept in the workspace shadow repo. |
| `context_window_tokens` | `32000` | Global window default when no model catalog entry resolves. |
| `spool_retention` | `64` | Spool files kept per session. |
| `receipt_retention` | `100` | Flight receipts kept per session. |
| `domain_tools_on_demand` | `true` | Niche tools admitted by keyword/operator stamp. |

### Personas

`persona` is the **name** of a persona file injected as the first instruction
tier of every context build. Resolved across three scopes —
`<workspace>/.oxagent/personas/<name>.md` (per-project voice) first, then
`~/.oxagent/personas/<name>.md` (machine voice), then the bundled voices
materialized into `<config_dir>/personas-bundled/`. Names are safe file stems
(letters, digits, `-`, `_`). Persona files are personal settings, never repo
content, and scored benchmark cells strip them. The bundled voices — `concise`,
`mentor`, `hype`, `socratic` — are always available, so a fresh install has a
standing voice without touching the filesystem.

```toml
[agent.loop]
persona = "hype"
```

### Post-run hook

A sandboxed command executed after every run's terminal state. Environment:
`OXAGENT_HOOK_SESSION_ID`, `OXAGENT_HOOK_RUN_ID`, `OXAGENT_HOOK_STATUS`,
`OXAGENT_HOOK_TOTAL_TOKENS`, `OXAGENT_HOOK_WORKSPACE`.

```toml
[agent.loop]
post_run_hook = "osascript -e 'display notification \"done\"'"
```

### Compaction

`compaction_strategy` decides what a compaction leaves in context:
`llm` (default) writes a one-shot semantic recap; `preview` keeps a lossy
one-line digest with no LLM call; `archive` writes the cut prefix verbatim to
`.oxagent/compaction/<session>/` in the workspace and leaves a pointer plus
digest, so the model can grep the file for elided detail. Every strategy
degrades to the preview digest on failure; benchmark cells always use the
digest. Settings → Advanced exposes the same switch.

`compaction_force_ratio` compacts deterministically once the projected prompt
crosses that fraction of the compression budget (window ×
`compression_threshold`) at an iteration boundary, instead of relying on the
80%/95% wrap-up nudges that weak-tool-adherence models ignore.

### Instruction tiers

`nested_instruction_injection`: when a run successfully reads or edits a file
whose nearest `AGENTS.md` is deeper than the brief's static depth-2 walk, that
file's instructions are injected as a system note at the next tool-iteration
boundary (bounded: ≤2 files per boundary, ≤4 per run). Related and not
configurable here: the user instruction tier reads `~/.agents/AGENTS.md`
(runtime-resolved, never set from TOML), and repo ancestors between the workspace
and the git toplevel join the brief automatically.

`ancestor_instruction_files` controls that repo-ancestor tier alone. Scored
benchmark cells pin it false so a fixture's host repo conventions never steer a
cell.

### Retention in this section

`checkpoint_retention` bounds the workspace shadow repo (default 200). The
auto-checkpoint fires before every mutating tool call; once history reaches
twice the cap it is compacted back down (same trees and subjects, new hashes —
restore is guaranteed for listed checkpoints). `spool_retention` prunes the
per-session spool after each new write; deleting a session removes its whole
spool directory. `receipt_retention` bounds flight receipts the same way (child
rows cascade; benchmark task-run rows survive via `ON DELETE SET NULL`). A large
value effectively unbinds.

### Context window resolution

`context_window_tokens` is the global default for the pressure meter and the
compaction trigger, resolved per profile as: profile `context_window_tokens` →
built-in model catalog → this value.

### Domain tools

`domain_tools_on_demand` keeps the niche tools — the benchmark trio
(`benchmark_control`/`benchmark_inspect`/`benchmark_query`), `router_probe`,
`canvas`, `recall_sessions`, `summarize_paths` — off the wire tool list, the
prompt tool index, and dispatch until a session admits them (keyword match on
the send or `/benchmark-mode on`). It keeps the median
session's request at the core surface (~22 KB serialized). `false` restores the
everything-registered surface.

## `[multi_agent]`

| Key | Default | Notes |
| --- | --- | --- |
| `default_agent` | first profile | Profile every un-pinned session uses. |
| `default_project_agent` | unset | Profile project sessions default to. |

`default_project_agent` lets you keep a chat-tuned profile as the global default
while project work (a session with a project root) picks up a coding-tuned one
automatically. It falls back to `default_agent` when unset or when the named
profile doesn't exist.

```toml
[multi_agent]
default_agent = "local"
default_project_agent = "coder"
```

Provider connections are persisted in SQLite after first runtime start; the TOML
form below seeds them on first run. Two profiles can share one endpoint and key:

```toml
[multi_agent.connections.deepseek]
name = "DeepSeek"
base_url = "https://api.deepseek.com/v1"
provider_type = "cloud"
headers = { "X-Title" = "OxAgent", "HTTP-Referer" = "https://github.com/oxagent" }

[multi_agent.agents.deepseek_pro]
connection = "deepseek"
role = "big"
[multi_agent.agents.deepseek_pro.provider]
model = "deepseek-pro"

[multi_agent.agents.deepseek_flash]
connection = "deepseek"
role = "small"
[multi_agent.agents.deepseek_flash.provider]
model = "deepseek-flash"
reasoning_effort = "high"
thinking_style = "deepseek_model"
[multi_agent.agents.deepseek_flash.behavior]
context_window_tokens = 1000000
```

`headers` are sent with every request to the endpoint. Values are literal
strings; auth/encoding headers stay harness-managed and always win over entries
here. Every request also carries a default `User-Agent: oxagent/<version>` (a
missing UA reads as a bot to Cloudflare-fronted gateways) — override it
per-connection if the endpoint demands a specific client identity.

`reasoning_effort` (`off|minimal|low|medium|high|max`, unset = nothing is sent)
and the optional pin `thinking_style`
(`glm_toggle|glm_effort|qwen_toggle|deepseek_thinking|numeric_effort|deepseek_model|openrouter_effort|effort|responses_effort|none`)
control outbound thinking. `api_mode` selects the wire: `chat_completions`
(default) or `responses`. `disabled` is the stored state of a retired transport
and refuses every request until you select one of those two wires. Retired
`api_mode = "messages"` and `thinking_style = "messages_budget"` values are
never honored — see [retired keys](#retired-keys). `thinking_style` pins the
wire dialect instead of
auto-detecting it from the endpoint host or model prefix; both can also be set
at connection level as the per-endpoint default, and the profile value wins when
it contributes its own. The desktop profile form's Thinking style select shows
Auto first — labelled with the dialect detection resolved to — then Off, then
the endpoint's own dialect family; the remaining provider dialects sit in a
second group.

`behavior.context_window_tokens` overrides the token budget the pressure meter
and compaction use. Unset → resolved from the built-in model catalog (e.g.
`deepseek-v4-flash` → 1_000_000) or the `[agent.loop]` global default. Must be
> 0 when set.

`behavior.turn_text_char_cap` overrides retained turn text for a model profile
(**Retained turn text** in the profile editor). A blank value inherits the global
limit. The benchmark task editor can override that value in **Limits** for
OxLoop targets. This limit is separate from `stream_output_char_cap`, which
stops an overlong provider stream rather than only limiting retained text.

### Storing keys

`api_key_ref` and `secret_configured` are managed by OxAgent when you store a key
through the UI or CLI: a cloud profile gets `api_key_ref = "keyring:…"`
alongside `secret_configured = true`. Don't set `secret_configured` by hand — it
tracks whether the referenced key is currently in the OS secret store. API keys
never go in config: use `api_key_ref = "file:<name>"` (the default),
`env:VAR`, or `keyring:svc/acct`.

## `[security]`

| Key | Default | Notes |
| --- | --- | --- |
| `sandbox_mode` | `non-main` | `full-access` opts out of OS isolation. |
| `approval_policy` | `prompt` | `prompt`, `workspace`, or `unattended`. |
| `allow_full_access_land` | unset | Land `git commit`/`push`/`tag` without the floater. |
| `sandbox_read_roots` | `[]` | Extra absolute read roots for the shell sandbox. |
| `extra_child_path_dirs` | `[]` | Dirs prepended to the sandboxed child's `PATH`. |
| `approved_command_prefixes` | `[]` | Approval shortcuts: entries skip the prompt. |
| `denied_command_prefixes` | `[]` | Hard blocks, regardless of mode or grants. |

### Full Access

Setting **both** of these composes Full Access (trusted use only):

```toml
[security]
approval_policy = "unattended"   # writes and shell auto-run
sandbox_mode = "full-access"     # commands run unsandboxed on this host
                                 # with your git/ssh/gh credentials
                                 # (requires network enabled)
```

Commands — including ones not in the command policy — run unsandboxed as you,
file writes and swarm applies run without approval stops, and a proposed plan
auto-approves in a headless run. Gateway auth, workspace path safety, and the
sandbox `"off"` rejection are **not** bypassed, and `git commit`/`push`/`tag`
still stop at the approval floater unless you set `allow_full_access_land`
(or grant the command for the session). The session-scoped shape is normal: the
desktop **Full Access…** toggle or `oxagent agent --full-access` writes these two
overrides for one session and keeps them visible in `/status`.

### Sandbox read roots

Absolute directories the shell sandbox grants read access to, and whose binaries
read-only commands may name as path operands — so toolchain trees outside the
workspace work without symlink bridges (a `diff` against
`/Applications/Xcode.app/.../SwiftUI.swiftmodule`, or calling
`/Applications/Xcode.app/Contents/Developer/usr/bin/simctl` directly). The
path-command rung floats an approval (its argv is unreadable to the arg check)
and runs with a writable workspace, like any read-write rule. Entries must be
absolute, contain no `..`, and never overlap the operator state dirs (config dir,
`~/.oxagent`, `~/.oxmark`) — writes and the working-directory jail are
untouched.

```toml
[security]
sandbox_read_roots = ["/Applications/Xcode.app"]
```

### Child `PATH` and environment

`extra_child_path_dirs` handles per-user toolchain managers the fixed safe PATH
can't see; a leading `~` expands to your home directory, entries must be absolute
after expansion, and the same directories are granted sandbox read access so the
binaries resolve. `swiftly` (`~/.swiftly/bin`) is auto-detected and needs no
entry.

`extra_child_env` injects machine-specific facts your toolchains need, declared
once instead of rediscovered by the agent every session (a `DEVELOPER_DIR`
pointing at full Xcode when `xcode-select` is on the Command Line Tools,
`ANDROID_HOME`, `JAVA_HOME`, …). Values are literal; the child's filesystem
sandbox is unchanged. Sandbox-owned variables (`PATH`, `HOME`, `USER`, `TMPDIR`,
…) are rejected at validation. The child always carries your `USER`/`LOGNAME`.
It is a table, so it nests under `[security]`:

```toml
[security]
extra_child_path_dirs = ["~/.cargo/bin"]

[security.extra_child_env]
DEVELOPER_DIR = "/Applications/Xcode.app/Contents/Developer"
```

### Command prefixes

Settings → Advanced → **Command approvals** edits both lists. One
argument-boundary prefix per entry (a trailing `*` matches a family).

- `approved_command_prefixes` are approval shortcuts: an entry makes its command
  skip the routine approval prompt. It does **not** bypass the command policy
  (which decides whether the agent may even ask) and network gates still apply.
- `denied_command_prefixes` are hard blocks: they win over saved approvals and
  thread grants, even in unattended mode.

```toml
[security]
approved_command_prefixes = ["cargo test", "npm run lint"]
denied_command_prefixes = ["git push", "rm"]
```

The iOS surface needs no entries: the defaults already cover the read-only Apple
surface (`xcrun` SDK probes, `simctl list`/`status`, `xcodebuild -list`/
`-showBuildSettings`) plus the mutating verbs at read-write (`simctl boot`/
`install`/`launch`/`io`, `xcodebuild`, `swiftc` — each floats an approval once
per prefix under `prompt`). Add entries only for what the defaults don't cover,
e.g. the device-erasing and permission verbs, deliberately not default.

Absolute-path toolchain binaries (`/Applications/Xcode.app/.../simctl`) are
admitted by `sandbox_read_roots`, not by a prefix entry.

## `[swarm]`

[Grug Swarm](grug-swarm.md#start-a-swarm) is available by default, but ordinary
chats start with delegation off. To allow delegation by default, set these
keys in the existing `[swarm]` section of your active `config.toml`:

```toml
[swarm]
enabled = true
default_on = true
```

The lead model still decides whether to use a worker (`grug_agent`) or a
batch (`swarm_spawn`). This does not grant write access.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Makes Grug Swarm available on the gateway. When false, neither the chat default nor a thread choice can enable delegation. |
| `default_on` | `false` | Allow delegation in new and existing ordinary chats unless the thread has an explicit On or Off choice. Settings → Advanced → Grug Swarm by default. Does not enable a disabled swarm subsystem, launch workers or change permissions. |
| `default_workers` | `3` | Worker slots a launched swarm opens (3-up sweet spot); the session roster's `worker_count` overrides it for that session's launches and delegated waves. An explicit `worker_count` may also be 1 (single-worker swarm); only the implicit default floors at 2. |
| `max_workers` | `64` | Gateway ceiling from `default_workers` to 2048. Set [Worker ceiling](grug-swarm.md#worker-limits) in the desktop app; thread slots are separate. |
| `max_iterations` | unset | Per-child iteration cap, resolved launches-first: this override → the worker profile's own `max_iterations` → the spawning session's turn ceiling. The UI's 0 clears the override (it is not "unlimited"); config rejects `max_iterations = 0` when set. |
| `max_waves` | `64` | Cap on numbered waves a single swarm run may fan out; `> 0` validated (a large value effectively unbinds). The planner is told the budget, and a wave past it is refused. Editable in Swarm settings. |
| `max_total_tokens` | unset | Run-wide budget across planner + children. |
| `max_task_chars` | `8000` | Char cap per child task body; bounds `[200, 100000]`. |
| `preserve_worktrees` | `false` | Keep child worktrees after a run. |
| `wave_retention` | `100` | Durable wave notes kept per session. |
| `planner_probe` | `true` | Skip a dead Big Brain before it bills a timeout turn. |
| `ramp_initial` | `5` | Launch ramp: children beyond this count are spaced out. |
| `ramp_delay_ms` | `700` | Spacing per ramped child; `0` disables pacing. |
| `flow_shrink_cooldown_ms` | `30000` | AIMD: minimum spacing between width shrinks. |
| `flow_quiet_grow_ms` | `180000` | AIMD: +1 width slot per quiet interval. |
| `flow_max_requeues` | `2` | AIMD: max suspend+requeue of a rate-limited child. |
| `child_wall_clock_seconds` | `3600` | Wall clock per child execution attempt. |

Raising `default_workers` above 3 on a free-tier model id (a `:free` suffix)
trips per-minute rate limits — switch those workers to a paid model id first.
A child's execution is bounded by `child_wall_clock_seconds`, which is
independent of the parent's turn watchdog.

### `[grug_agents]`

Per-worker thinking defaults and named subagent types. `default_reasoning` sets
a thinking level per model; `named.<name>` defines a reusable subagent type with
its own description, tool allowlist, access pin, and instruction prelude.

```toml
[grug_agents.default_reasoning]
glm-flash = "high"

[grug_agents.named.scout]
description = "fast read-only scout for file sweeps"
tools = ["read", "grep", "glob"]
access = "read_only"
instructions = """Be fast. Report file paths and line-level facts."""
```

### Big/small roles and the 3-up roster

Agent role is set per profile under `multi_agent.agents.<name>`; it defaults to
`big`. The role is a preference hint, not a gate: any configured profile can
lead a swarm and any live profile can work as a child. `small` seeds the
default worker crew (falling back to every live profile when no profile is
marked small), the planner failover reserve prefers `big`, and Auto
routing/consult use the mark to pick lanes. Switch it from the brain mark in
the model picker, the provider list, or the Grug Swarm **Workers** panel (`PATCH
…/providers/:id/role`). Mark a fast local model `small` to seed it as a default
Grug worker:

```toml
[multi_agent.agents.grug-fast]
name = "Grug Fast"
role = "small"
# ...provider config...
```

Example [Grug Swarm](grug-swarm.md) roster: one GLM planner and Ling workers
share an OpenRouter connection. A single worker profile gives every child the
same model and endpoint. Set up the connection in **Settings → Providers…**.

```toml
[multi_agent.connections.openrouter]
name = "OpenRouter"
base_url = "https://openrouter.ai/api/v1"
provider_type = "cloud"
# api_key_ref managed by OxAgent (file:connection/openrouter/api_key)

[multi_agent.agents.glm-flash-big]
name = "GLM Flash (Big Brain)"
connection = "openrouter"
role = "big"
[multi_agent.agents.glm-flash-big.provider]
model = "z-ai/glm-5.3-flash"
temperature = 0.2
[multi_agent.agents.glm-flash-big.behavior]
max_iterations = 24          # 24 bounds a runaway planning turn

[multi_agent.agents.ling-small]
name = "Ling (Small Brain)"
connection = "openrouter"
role = "small"
[multi_agent.agents.ling-small.provider]
model = "inclusionai/ling-3.0-flash-fin:free"
[multi_agent.agents.ling-small.behavior]
context_window_tokens = 128000   # ling's window; keeps the pressure meter honest
```

## `[consult]`

A Small Brain working a long task can call the `consult` tool to reach up to a
Big Brain mid-turn. Off by default and opt-in; even when enabled it stays inert
until both a Big and a Small brain are configured.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | The single Consult on/off switch (Settings → Advanced → Consult). |
| `big_brain_access` | `"read_only"` | `read_only` or `workspace_write`. |
| `max_iterations` | `24` | Per-consult iteration cap. |
| `max_turn_seconds` | `600` | Per-consult wall clock. |
| `max_per_turn` | `8` | Consults a Small Brain may make in one outer turn. |
| `big_brain_read_tools` | built-in list | Explicit Big-Brain read allowlist. |
| `big_brain_write_tools` | built-in list | Explicit write allowlist. |

Every cap ships a bounded default, so a runaway reach-up stops instead of burning
the profile's full iteration ceiling; live-observed consults use 1–3 iterations,
under 90 seconds, ≤2 reach-ups per turn. The broker dedups identical questions
and reports the remaining per-turn count back to the Small Brain. TOML has no
null: a large explicit value (e.g. `max_turn_seconds = 86400`) is the escape
hatch to effectively unbind.

Unset tool lists are the built-ins (`read_only`:
`read`/`grep`/`glob`/`process_exec`/`skill_load`; `workspace_write` adds
`workspace_patch`/`apply_patch`). Set an explicit list to opt in or out:

```toml
[consult]
big_brain_access = "workspace_write"
big_brain_write_tools = ["read", "grep", "glob", "edit", "write"]
```

`consult` and `swarm_*` are always rejected (one level only), and the read list
rejects workspace-mutation tools (the read-only boundary).

## `[brain_router]`

The desktop composer's **Auto** tab (and `oxagent sessions auto`) classifies each
message and routes it to the Small or Big Brain, then streams that brain's turn
back.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | Auto routing is opt-in. |
| `engine` | `"prompt"` | `prompt` (small model classifies) or `deterministic` (keywords). |
| `prefer_local` | `true` | Bias toward local providers. |
| `max_message_chars` | `4000` | Classification input cap. |
| `router_model` | unset | Explicit classifier model. |

`prompt` needs a small-brain profile (`role = "small"`) or an explicit
`router_model`; if neither resolves it degrades transparently to the
deterministic engine so Auto keeps working instead of silently disabling.
`deterministic` is a keyword heuristic with zero latency and zero tokens. A
config without this section never re-routes a send aimed at a pinned or default
agent.

## `[web_search]`

The `web_search` tool (query → ranked results).

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Master switch. |
| `provider` | `"duckduckgo"` | `duckduckgo`, `keenable`, `tavily`, `brave`, `exa`. |
| `api_key_ref` | unset | Required only for the paid providers. |
| `max_results` | `8` | Results per query. |

The keyless default is a free chain: DuckDuckGo (html + lite surfaces) first,
then the keyless Keenable index. `provider = "keenable"` selects Keenable alone;
`"tavily"`/`"brave"`/`"exa"` serve through the same provider trait when
`api_key_ref` resolves (standard `file:`/`env:`/`keyring:` secret mechanism), and
an unresolvable key falls back to the free chain with a warning naming the swap.

```toml
[web_search]
provider = "tavily"
api_key_ref = "env:TAVILY_API_KEY"
```

### Web tool permissions

Public `web_search` and anonymous public `web_fetch` calls do not ask by default.
Search terms go to the configured provider. Do not include private workspace
content or credentials in search queries, fetch URLs, or headers.

- `tools.overrides.web_search.require_approval` and
  `tools.overrides.web_fetch.require_approval` (default `false`) require a
  one-time operator decision before each call. They still apply in Full Access;
  the CLI's unattended `--yes` / `--full-access` declines these calls.
- `tools.overrides.web_fetch.allowed_hosts` optionally restricts fetches to exact
  hostnames, including redirect targets. An absent list means no additional
  host restriction; an empty list denies every destination.
- `tools.overrides.web_fetch.allow_private_hosts` (default `false`) enables
  private destinations, but every request under that override requires one-time
  approval. Prefer combining it with an exact host allowlist. Custom headers also
  require approval, and any approval-gated fetch follows only same-origin
  redirects. URLs with embedded credentials and redirects from HTTPS to HTTP
  are refused. The downloaded body is capped at 5 MB before extraction.

These settings govern the built-in tools, not shell commands, browsers, or
separately installed MCP servers.

## `[mcp]`

Model Context Protocol servers extend the agent's tool catalog. They are opt-in
and unavailable in scored benchmark runs. **Settings → Advanced → MCP Servers…**
shows connection status and controls whether configured servers are active;
`oxagent mcp list` reports status from the CLI. Server definitions are profile
settings; the status dialog does not author them.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | Master switch. |
| `require_approval` | `"mutations"` | Pause for tools from servers marked `mutation = true` under interactive approval policies. `"all"` also gates calls to other servers. |
| `servers` | empty | Definitions keyed by server name. Names may use ASCII letters, digits, `_`, and `-`. |

Each `[mcp.servers.<name>]` entry accepts:

| Key | Default | Notes |
| --- | --- | --- |
| `type` | `"stdio"` | `"stdio"` for a local subprocess or `"http"` for streamable HTTP. |
| `enabled` | `true` | Per-server switch. |
| `mutation` | `false` | Mark tools as changing external state. Those calls also run serially and are blocked in plan mode. |
| `command`, `args` | unset, `[]` | Stdio executable and arguments. `{workspace}` in an argument expands to the configured workspace. |
| `cwd`, `env` | unset, empty | Stdio working directory (relative to the workspace if not absolute) and extra environment entries. |
| `url`, `headers` | unset, empty | HTTP endpoint and static request headers. |
| `timeout_seconds` | `60` | Tool call timeout. |
| `startup_timeout_seconds` | `10` | Timeout for initialization and tool discovery. |

## `[benchmark.pier]`

Optional integration with an external Pier checkout and Harbor-format task
sets. Pier owns the container, sampling settings, and verifier. See the
[CLI guide](cli.md#pier-benchmarks) for import and run commands. The Bench run
wizard's **New / edit targets…** control manages targets for a configured harness.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | The section is inert when disabled. |
| `project` | unset | Required Pier checkout (`uv run --project … pier`). |
| `dataset` | unset | Required default dataset root; used for imports with an unqualified task directory. |
| `datasets` | empty | Optional dataset roots keyed by benchmark ID. |
| `runs_dir` | unset | Required output directory for trial results. |
| `pythonpath` | unset | Adapter package directory if the chosen agent needs it. |
| `api_key_ref` | unset | Optional `file:`, `env:`, or `keyring:` reference for the key passed to the container. |
| `api_key_env` | `"OPENROUTER_API_KEY"` | Environment variable name for the referenced key. |
| `prune_images` | `true` | Remove the task's container image after each cell. |
| `targets` | empty | At least one target is required when enabled. |

`[benchmark.pier.targets.<name>]` exposes a target as `pier:<name>`. `model`
identifies the model in the run picker and results. `args` (default `[]`) adds
arguments to `pier run`; `env` (default empty) adds environment variables to
the Pier process. OxAgent's sampling and turn settings do not apply to these runs.

## `[features]`

Master switches for features that have no config section of their own; every
other subsystem is a single `enabled` toggle in its own section. An absent
section is identical to all defaults, and unknown keys are rejected.

| Key | Default | Gates |
| --- | --- | --- |
| `slash_commands` | `true` | The whole `/command` surface. |
| `session_stats` | `true` | `/stats`, the stats route, `sessions stats`. |
| `skills` | `true` | Skill discovery, `skill_load`, `/skill`. |
| `question` | `true` | The `question` clarifying tool. |

See [feature flags](feature-flags.md) for the gate points.

## `[memory.retention]`

How long the local database keeps its audit layer. Tracking itself is never
optional; these knobs bound what the sweeps delete. Every scope is days-based and
`0` = keep forever. Sweeps run at gateway startup and every
`sweep_interval_hours`, and on demand via `oxagent memory purge` or
Settings → Basic → **Data & retention**.

| Key | Default | Deletes |
| --- | --- | --- |
| `run_diagnostics_days` | `30` | Run events, run steps, flight receipts (never the transcript). |
| `benchmark_runs_days` | `0` | Terminal benchmark runs and their bookkeeping sessions. Keep-forever by default: a scorecard costs real tokens to reproduce and next to nothing to store, so aging it out is an explicit choice. |
| `archived_session_days` | `0` | Archived sessions whole, transcript included. |
| `backup_files_days` | `90` | `memory.bak.*` / `memory.db.bak.*` rebuild backups (the newest copy always survives). |
| `goal_events_days` | `30` | Session-goal change-log rows. |
| `sweep_interval_hours` | `24` | Hours between sweeps; `0` sweeps at startup only. |

Only `archived_session_days` can delete a transcript: it deletes an archived
session whole, transcript included, and ships at `0`. Otherwise transcript rows,
`agent_runs` summary rows, and the live database file sit outside every knob, so
the database grows with your history until a scope or `Purge now…` reclaims it.
The settings card's size line reads the live file, and the reclaimable share it
shows is what an explicit purge vacuums.

## `[goal]`

A durable per-session objective with a lifecycle (active / paused /
budget_limited / complete), bounded autonomous continuation while active, and a
completion verifier the model cannot overrule. The `/goal` slash command, the
goal routes, the desktop ◎ Goal chip, and `oxagent sessions goal` all drive the
same lifecycle.

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Single off-switch: refuses goal writes, unregisters `goal_read`. |
| `continuation_enabled` | `true` | A pinned goal is a working goal, not a note. |
| `max_iterations` | `1600` | Per-goal continuation cap; reaching it pauses the goal. |
| `failure_pause_threshold` | `3` | Consecutive failed/no-progress runs before auto-pause. |
| `verify_enabled` | `true` | One-shot verifier must confirm the requirements. |
| `verify_profile` | first small brain | Provider profile for the verifier. |
| `default_token_budget` | unset | Token budget stamped onto new goals (omit = unbounded). |

`1600` is eight times the interactive turn budget: a goal's autonomous allowance
is an order of magnitude past a normal run's, and the failure and window-cycle
guards stop a runaway long before the backstop. Consecutive
completion-verifier infrastructure failures count toward the same failure bound,
so a dead verifier pauses the goal instead of spinning.

## `[command_center]`

Display thresholds for the cross-session board. Board-only: these decide how the
board sorts and folds rows, never what a thread is doing.

| Key | Default | Notes |
| --- | --- | --- |
| `stalled_after_minutes` | `120` | How long a thread may sit stalled before its row stops wearing warn ink. `0` = never age out. |

The row still names the state it is in; only the shout goes. Nothing is stopped
or parked by this.

## Retired keys

A retired key never breaks a boot: the loader lifts it in memory with a
warning and leaves your file untouched, and `oxagent config migrate` parks it
under `[legacy]` with a comment naming the retirement (`--prune-legacy` is the
explicit cleanup). Nothing reads a retired key — it is never honored as if it
still worked. See [configuration
migration](runtime-contracts.md#deployment-preflight-and-compatibility-migration)
for the deployment preflight.

Retired with the messages-transport removal:

| Key | Retirement |
| --- | --- |
| `[agent.loop] cache_control_breakpoints` | The setting is unused; supported transports manage prompt caching without explicit breakpoints. |
| `api_mode = "messages"` (profile or connection) | The transport is disabled: the value becomes `disabled`, which refuses use until you select a supported provider. |
| `thinking_style = "messages_budget"` (profile or connection) | Retired thinking style; the profile inherits its provider default. |

## Where the code lives

- Schema and validation: `crates/config/src/schema.rs`, `crates/config/src/validate.rs`
- Retired keys and their migrations: `crates/config/src/retired.rs`
- Feature flags: `crates/shared/src/features.rs`
- Runtime contracts for these settings: [runtime contracts](runtime-contracts.md)
