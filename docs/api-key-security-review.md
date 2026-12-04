# API-key handling — OxAgent vs. open-source peers

Reviewed 2026-09-03. Companion to [`secret-metadata-model.md`](secret-metadata-model.md)
(the implementation design); this document is the honest external-facing statement of what
OxAgent does with model-provider API keys and how that compares with other open-source
coding agents. It exists because an early README draft claimed "API keys never leave your
machine" — an over-promise: the key necessarily transits to the configured model endpoint
on every API call, because that is what an API key is for.

## What we claim (and can defend)

1. **Stored locally.** Keys live in a 0600 `secrets.json` in the OxAgent config dir
   (atomic write: temp + rename), an environment variable (`env:VAR`), or the OS secret
   store (`keyring:service/account`, opt-in; native backends per OS). Keys are never
   written to `config.toml`, never stored in the SQLite database, and never appear in
   gateway API responses (not even prefix/suffix hints — the status surface exposes only a
   boolean `secret_configured` and a category label `file`/`env`/`keyring`, or `custom`
   for any other reference shape).
2. **Sent only to the endpoints you configure.** The key travels exclusively to the host
   of the profile's (or connection's) `base_url` — in the `Authorization`/`x-api-key`
   header of chat requests, `/models` discovery, and the key-verification probe. Those are
   all the same configured host. OxAgent has no telemetry, no crash reporting, and no
   servers of its own; the only other network egress is agent tools the operator triggers
   (web search/fetch) and the user-initiated update check, none of which carry provider
   keys.
3. **Not exposed to agent-run commands through the environment.** Both shell-execution
   rungs build the child environment with `env_clear()` plus a fixed allowlist — PATH,
   HOME, TMPDIR, LANG on both rungs; the git/gh config pointers and `SSH_AUTH_SOCK` only
   on the host rung — so the gateway process's environment, including `env:`-referenced
   keys, is never inherited by agent commands. Sandboxed rungs also give the file
   filesystem confidentiality: on macOS the Seatbelt profile is deny-by-default (reads
   outside the workspace, scratch dir, and system toolchain roots are denied), and on
   Linux the bubblewrap rung tmpfs-masks the product-owned state — the config dir
   (`config.toml`, `gateway-token`, `secrets.json`) and the home-level `.oxagent` (and
   legacy `.oxmark`) dir — so those are unreadable inside the sandbox too. The two
   remaining rungs fall short of that bar and say so: the Landlock fallback (used only
   when bubblewrap is absent) grants the system root read and has no deny rules, so the
   config dir is readable there, and Windows has no kernel sandbox at all (the command
   runs on the host under the scrubbed environment). The host rung (Full Access) can
   read everything; see "What we do not claim". Confinement here describes **spawned
   commands**: the file tools are their own column, and it is a different one — see the
   first bullet under "What we do not claim".
4. **In-process hygiene.** Resolved keys are held in `secrecy::SecretString`
   (zeroized on drop, redacted `Debug`) with a single deliberate declassify boundary at
   header construction; the 60-second UI status poll never reads the secret store at all
   (metadata-only projection), and in-memory caches are invalidated when a key is
   replaced or deleted.

## What we do not claim

- **The file tools read any path outside the masked operator-state set.** `read`,
  `grep`, `glob` and `view_image` run inside the gateway process, so the sandbox's read
  grants do not apply to them. Their only boundary is the masked set — the config dir,
  `~/.oxagent`, `~/.oxmark` — so a path outside it, `~/.ssh/id_rsa` included, is
  readable with no approval stop under every approval policy. This is the industry norm
  (Claude Code and the peers in the table below work the same way) and it is a
  deliberate choice: a read model stricter than the field's would have to be
  re-explained through every skill, workflow and benchmark. What it means in practice:
  treat the machine's other credentials as reachable by a prompt-injected run, and keep
  anything you would not hand an agent out of `~` or behind a sandboxed-only workflow.
- The key **is transmitted to your model provider** on every API call. That is inherent to
  using a hosted LLM; no client can avoid it. Cloud endpoints are `https://`; local
  runtimes are typically plain `http://localhost`, which is fine only because loopback
  traffic never leaves the machine.
- **Full Access mode can read your keys.** By design, Full Access runs agent commands
  unsandboxed on the host as you — such a command can `cat` `secrets.json` exactly as it
  can read `~/.ssh/` or `~/.aws/credentials`. This is the documented tradeoff of the mode,
  not a leak, but it means "the agent can't reach your keys" is only true for sandboxed
  and approval-gated rungs.
- **Two sandbox rungs remain write-confined, not read-confined.** The Landlock fallback
  (used on Linux only when bubblewrap is absent) grants the system root read and has no
  deny rules, so a sandboxed command can *read* `secrets.json`; on Windows there is no
  kernel sandbox at all. Everywhere else the key is doubly out of reach: the environment
  scrub keeps it out of the child process, and the filesystem keeps the file unreadable —
  macOS Seatbelt deny-by-default, and the Linux bubblewrap rung tmpfs-masks the
  product-owned dirs.
- **The OS keychain is not magic.** On macOS, any process running as your user can read
  keychain entries via the `security` CLI (this is true for every application's keychain
  use — see the peer survey below). The keychain's value is at-rest protection
  (disk images, backups, sync), not defense against code running as you.
- A compromised model endpoint receives your key by definition. Choosing trustworthy
  endpoints is an operator decision; the custom-base-URL escape hatch is powerful and
  therefore trust-carrying.

## How open-source peers store the same keys

| Tool | Default at-rest storage | Keyring option | Notes |
|---|---|---|---|
| **OxAgent** | 0600 `secrets.json` (file store) | Yes — `keyring:` opt-in | Keys never in config files or DB; metadata-only status path; scrubbed child env |
| An OpenAI-hosted agent CLI | plaintext JSON auth file in the home directory | MCP OAuth tokens only | An env var avoids the file; community guidance treats the file as password material |
| An Anthropic agent CLI | macOS: OS Keychain; other OS: 0600 plaintext JSON in a home dotfile | Yes (macOS default) | Any user-level process can read a macOS keychain entry via the `security` CLI |
| A terminal pair-programming tool | `.env` plaintext (home dir, git root, or cwd) | No | Docs recommend the `.env` file; a repo-root `.env` risks accidental commit (must be gitignored) |
| A VS Code agent extension | VS Code `SecretStorage` → OS keychain (Electron safeStorage) | Yes (default) | Best-in-class at rest; tied to the editor profile, doesn't persist in web editors |
| A local agent platform | OS keyring via the Rust `keyring` crate | Yes (default) | Falls back to plaintext YAML in the config dir when the keyring is unavailable/disabled; same crate family OxAgent uses |
| **Continue.dev** | `config.json` / `config.yaml` — plaintext, in the config file itself | No | Long-standing open issues (#1729, #4643) request secure storage |
| **OpenHands** (All Hands AI) | UI settings storage (local config/DB, plaintext) | No | Keys managed in the Settings UI |

Reading of the field: the spread is wide. Plaintext-in-config remains the most common
shape; keychain-by-default is practiced by the editor-extension and keyring-crate camps
(macOS only for the Anthropic CLI). OxAgent's design — 0600 file default that survives
rebuilds without OS prompts, keyring opt-in, env escape hatch, keys kept out of config
files and the database entirely — sits at the careful end of the distribution, closest
to the keyring-crate model with stronger metadata hygiene.

## Threat-model summary

| Vector | OxAgent posture |
|---|---|
| Config file checked into git / synced | Key never present in it |
| `secrets.json` read by local malware running as you | Possible (0600 mitigates other users, not your own processes) — same as `~/.aws/credentials`; keyring at rest raises this bar |
| Disk image / backup theft | Mitigated best by `keyring:`; 0600 file is the pragmatic default |
| Agent-run commands snooping | Scrubbed env on every rung (`env_clear()` + allowlist). Sandboxed rungs: macOS Seatbelt denies config-dir reads; Linux bwrap tmpfs-masks the config dir and `~/.oxagent` (unreadable); the Landlock fallback and Windows stay read-visible — documented. Host rung (Full Access): can read everything you can — documented tradeoff |
| Key transiting the network | To configured endpoints only, over their scheme (`https` for cloud; loopback http for local runtimes) |
| Key exposure via gateway API/UI | Only `secret_configured` bool + backend category; no value, no prefix/suffix |
| Keys in logs / SQLite | Not written to either; in-memory copies are zeroized on drop |

## Pointers into the code

- Storage backends, atomic 0600 writes, ref grammar: `crates/llm-providers/src/secrets.rs`
- Lazy resolution + `SecretString` cache + declassify boundary:
  `crates/llm-providers/src/openai.rs` (`api_key`, `build_headers`)
- Metadata-only status projection (no secret-store reads on the poll path):
  `crates/gateway/src/http/provider_config.rs`
- Scrubbed child environments + product-state masking on the bwrap rung:
  `crates/tools/src/builtin/mod.rs`
  (`prepare_child_environment`, `prepare_host_environment`, `sandbox_mask_paths`)
- Design history and the keychain-prompt problem that shaped this:
  [`secret-metadata-model.md`](secret-metadata-model.md)
