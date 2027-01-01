# OxAgent 0.6.0

Since [0.5.2](release-notes-0.5.2.md), Grug Swarm can use any active profile
as a planner or worker, the desktop does less work while answers stream, and
OxMark can turn a chat description into a benchmark. **If you rely on the
four-wave limit, set it explicitly before upgrading.**

**Before upgrading:** Connections using the retired `messages` transport will
be disabled. Review the [OxPL-1.1 license](../LICENSE) and the upgrade steps below.

## What changed

- **Worker permissions and cancellation.** Tasks without an individual
  access setting now inherit the batch setting. Stopping a worker during a
  tool call records a cancellation. Rejected steering notes explain why
  the board refused them.
- **Native compatibility.** Windows gateway startup checks for conflicting
  listeners, and worker changes can be captured on Windows. Linux command
  execution retries transient process creation failures.
- **Larger Grug waves.** Open **Grug swarm → Advanced → Workers & permissions…**,
  set **Worker ceiling**, then choose **Save worker ceiling**. Select **Worker
  slots** for the thread separately. The ceiling can reach 2,048, but still
  defaults to 64 with 3 slots per thread. Large waves can increase costs and
  memory use. [Worker limits](grug-swarm.md#worker-limits) explains pacing.
  The shared channel now holds 1,024 notes per wave. Worker names include
  Pinyin and vintage names, with numbered suffixes after each rotation.
- **Consult.** Asking another model for advice is opt-in and separate from
  allowing Grug workers to take tasks.

- **Grug Swarm by default.** In Settings → Advanced, turn delegation on or off
  for new and existing chats. It starts off. Each thread's own On or Off wins;
  choose **Use Settings default** in the Grug menu to follow the setting again.
  Enabling it lets the model delegate without starting a swarm or changing
  worker permissions.
- **Grug Swarm.** Big and Small are preferences, not restrictions. Choose the
  worker count per session, including a single worker. Background completions
  wake the planner, finished workers collapse into a summary, and approvals
  stay visible. If Git cannot capture a worker's changes, OxAgent keeps the
  checkout and reports its path for recovery. See [Grug Swarm](grug-swarm.md).
- **Chat.** Retry and Regenerate replace the selected turn instead of appending
  a duplicate. Resending an earlier turn replaces the conversation from that
  point forward. Streaming updates patch the changing end of the answer, and
  worker updates are batched separately from the main transcript.
- **Providers.** ChatGPT subscription sign-in can reuse a verified registration.
  Sign-out clears local tokens. The thinking picker starts with Auto, supports
  GLM 5.3 and saves Responses reasoning settings. Step 5 and Hy4 Flash report
  their 1M-token context windows. If a model rejects audio, the run notifies you
  and retries without the clip, keeping images. To have the clip analyzed,
  choose an audio-capable model and attach it again.
- **OxMark.** New benchmarks start in chat; **Build by hand** opens the form.
  The first start installs missing built-ins, including any deleted under 0.5.2.
  Existing definitions are kept. Deletions after that first start persist.
  Archived profiles stay out of the target picker, comparison panels fit
  narrow windows, and failure reports exclude unfinished and cancelled runs.
- **Security and installation.** Web Push dependencies address RUSTSEC-2026-0387
  without replacing stored VAPID keys. Vite addresses GHSA-p4f5-76q4-ffq7 in the
  development server. The Windows installer script selects the x64 NSIS setup
  executable.

## Upgrading from 0.5.2

1. **Review the wave budget.** The default for `[swarm] max_waves` increases
   from 4 to 64. This is a ceiling, not a request to run 64 waves. Longer runs
   can consume more tokens. Explicit limits still apply. To retain the old
   limit, set `max_waves = 4` in the existing `[swarm]` section or use
   **Workers & permissions → Max waves per swarm run**. Zero is invalid.
2. **Back up your profile before first launch.** Quit OxAgent and stop any
   gateway using the same profile before copying the configuration and database
   together. The database upgrades from schema 103 to 107 on startup. The
   migrations allow the Responses thinking style, record template installations
   and allow stopped and out-of-turns worker states. The provider migration
   disables the retired transport and clears obsolete `messages_budget` pins.
   Endpoints, key references and profile bindings are retained. Choose a
   supported transport explicitly before using an affected connection. To go back, restore the
   pre-upgrade backup with the old binary rather than opening the upgraded
   database with it.
3. **Review retired settings.** Interactive image turns keep tools available
   even if `[agent] allow_tools_on_image_turns` was false. Benchmark tasks
   retain their own control. Legacy `[multi_agent.routing]` is accepted with a
   warning; review `[brain_router]` for active routing settings. Retired values
   do not enable routing. Loading does not rewrite the file.

If you use the CLI, run these read-only checks with the new binary against
that profile. Replace the example path with your own. Review the [migration instructions](runtime-contracts.md#deployment-preflight-and-compatibility-migration)
before applying any changes. `config migrate` parks retired values under
`[legacy]`; it does not convert them into active settings.

```sh
oxagent -c /absolute/profile/config.toml config check
oxagent -c /absolute/profile/config.toml config migrate --dry-run
```

## Downloads and source builds

Each [release](https://github.com/davidhaggerty/oxagent/releases) pairs
installers with matching source. Apple Silicon macOS (`.dmg`) is the primary
target. Windows x64 (NSIS `.exe`) and Debian/Ubuntu amd64 (`.deb`) are
experimental, not verified on real hardware. External-volume macOS updates
are unsupported: the app and temporary directory must share a volume.

Building the desktop from source requires Node.js 26 and Rust 1.96 or newer.
The release toolchain uses Rust 1.100.1. The `install-cli.sh` and
`install-cli.ps1` scripts have been removed. There is no standalone CLI archive;
[build the CLI from source](cli.md#install-and-configure). See the
[changelog](../CHANGELOG.md) for the detailed changes and [source offer](../SOURCE.md)
for licensing and rebuild instructions.
