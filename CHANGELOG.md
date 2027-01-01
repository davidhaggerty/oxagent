# Changelog

Notable user-facing changes to OxAgent are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). OxAgent uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); before 1.0, minor
releases may include breaking changes.

## [Unreleased]

## [0.6.0]

See the [0.6.0 release notes](docs/release-notes-0.6.0.md) for upgrade
steps, the new wave limit, retired settings and installer support.

### Added

- **Chat-first benchmark authoring.** Describe a new benchmark in chat or
  select **Build by hand** to open the form. Existing definitions can also
  be refined in chat.
- **Desktop worker ceiling.** Set up to 2,048 slots without editing TOML.
  The default ceiling remains 64, with 3 slots per thread. Each wave can
  hold 1,024 shared notes. Worker names stay distinct across rotations.
- **Grug Swarm by default.** Settings → Advanced sets the gateway default
  for new and existing chats (`[swarm] default_on`, initially false). A thread
  can override it or choose **Use Settings default** without resetting workers.
- **A wave budget setting for Grug Swarm.** `[swarm] max_waves` now defaults
  to 64 (was 4) and is editable outside `config.toml`: `GET`/`PATCH
  /api/v1/swarm-settings` carries it, and the desktop **Workers & permissions**
  modal adds a **Max waves per swarm run** field (`0` is rejected; a large value
  effectively unbinds). The planner is told the budget and a wave past it is
  refused. The planner progress ledger retains up to 64 waves within 512 KiB,
  evicting the oldest waves first. See [the
  `[swarm]` settings reference](docs/config-reference.md#swarm).
- **Built-in benchmark templates install once.** A shipped suite is installed
  on gateway startup and recorded in the new `benchmark_template_installs` table
  (schema v105), so a built-in template the operator deleted is not restored on
  the next start.

### Changed

- **Building from source requires Node.js 26.** The desktop package's
  `engines.node` floor, the CI and release workflows, and the documented
  prerequisites move from Node.js 24 to Node.js 26 (current LTS).
- **The release toolchain moves to Rust 1.100.1.** The CI and release
  workflow toolchain pins and the documented release prerequisites move from
  Rust 1.96.0 to 1.100.1 (current stable). The minimum supported Rust version
  stays 1.96: the workspace `rust-version` floor, the desktop shell manifest,
  and the documented build prerequisites do not change, and the refreshed
  dependency graph resolves entirely on crates compatible with 1.96. The
  edition stays 2021.
- **Dependency refresh for the release.** The desktop shell's lockfile takes
  semver-compatible patch updates (Tauri 2.13.1, Tokio 1.54.2, `tracing`
  0.1.45, `rustls` 0.23.49); the frontend package and lockfile move to marked
  18.4.2, highlight.js 11.13.0, axe-core 4.14.1, playwright-core 1.66.1,
  Vitest 5.1.2, `@tauri-apps/cli` 2.13.1, and Rollup 4.71.1. The vendored
  desktop Chart.js bundle moves from 4.4.3 to 4.6.3 (with its inlined
  `@kurkle/color` 0.6.6) and the bundled notices are regenerated. The Rust
  workspace lockfile is already current within its declared version ranges.
- **Grug Swarm planner and worker seats are role-agnostic.** Any configured
  profile can plan or work: the **Big Brain** / **Small Brain** mark is a
  preference hint (Big prefers the planner and failover reserve; Small marks
  the default worker crew), not a gate, and can be switched from the
  delegated-worker panel. Worker rosters accept any live profile; with no
  explicit roster the default is every Small-marked profile when any exist,
  otherwise every live profile. See [Grug Swarm](docs/grug-swarm.md).
- **Delegated waves honor the session's worker count.** A delegated chat wave
  and an implicit launch resolve the session roster's `worker_count`
  (persisted on `oxagent.grug_roster`, validated `1..=max_workers`) instead of
  always sizing from `[swarm] default_workers`. An explicit count of 1 is a
  valid single-worker swarm; only the implicit default floors at 2. Prompt
  guidance, spawn results and `swarm_status` state the per-wave slot budget,
  and the slot-limit error points at a follow-up wave.
- **The image-turn tools config key is retired.** `[agent]
  allow_tools_on_image_turns` is no longer read from `config.toml`: interactive
  runs always keep the tool surface on image turns, existing files still load,
  and `config migrate` parks the key under `[legacy]`. The only opt-out left is
  a scored benchmark task's own persisted `allow_tools_on_image_turns` column,
  which `scoped_benchmark_config` copies into the runtime-scoped field.
- **The thinking-style picker leads with Auto.** The desktop profile form's
  Thinking style select lists **Auto** first (naming the dialect detection
  resolved), then **Off**, then provider-grouped dialects, and adds the GLM 5.3
  dialect. Pinning `responses_effort` from the desktop now persists: schema
  v104 widens both `thinking_style` CHECK constraints by rebuilding the
  connection and profile tables in place, preserving rows.
- **Regenerate replaces the answer in place.** The chat regenerate icon now
  routes through the Edit & resend path, resolving the user turn behind the
  clicked answer and sending it with `edit_message_index`; the gateway
  truncates the stale turn and the UI swaps the prompt and one fresh answer
  instead of appending a duplicate user bubble and a second reply.
- **Archived provider profiles are omitted from benchmark targeting.** The
  benchmark run-target roster and the desktop run wizard no longer offer an
  archived profile; resolving an archived profile by explicit id still works.

### Removed

- **The retired messages transport.** Legacy connections and inline profiles
  on it become disabled rather than switching protocols automatically; they
  keep their endpoint, key reference, and profile bindings so an operator can
  edit them onto a supported transport. The retired thinking style clears to
  inherit, explicit cache breakpoints are retired, and `config migrate` parks
  the retired config keys under `[legacy]`. Generic OpenAI-compatible
  endpoints still accept operator-selected models.
- **License change.** OxAgent is now source-available under
  [OxPL-1.1 — No Anthropic or Claude](LICENSE#no-anthropic-or-claude).
  Anthropic, PBC receives no license. The terms reserve text and data mining
  rights against Anthropic and prohibit knowingly submitting OxAgent code to
  Claude or using OxAgent knowingly to access Anthropic services, even through
  a gateway. Compatible APIs and SDKs remain permitted for other providers.
  Earlier releases retain their original terms.
- **The standalone CLI installer scripts.** `scripts/install-cli.sh` and
  `scripts/install-cli.ps1` downloaded `oxagent-<target>.tar.gz` archives the
  release never builds — the release ships the desktop installers and the
  source archive only. Build the CLI from source per
  [the CLI guide](docs/cli.md#install-and-configure).

### Security

- Updated Web Push signing and encryption to `p256` 0.14 and `crypto-bigint`
  0.7.12 to resolve RUSTSEC-2026-0387 without changing stored VAPID keys.

### Fixed

- **Worker permissions and cancellation.** Tasks without an individual
  access setting now inherit the batch setting. Stopping a worker during a
  tool call records a cancellation. Rejected steering notes explain why
  the board refused them.
- **Native compatibility.** Windows gateway startup checks for conflicting
  listeners, and worker changes can be captured on Windows. Linux command
  execution retries transient process creation failures.
- A retry replaces the selected turn in place. Streaming patches the changing
  suffix of the answer and batches worker updates without delaying approvals.
- The planner wakes when background workers finish. If a model rejects audio,
  the run announces the rejection and retries without the clip, keeping images.
- Step 5 and Hy4 Flash resolve to their documented 1M-token context windows.
- Profiles with a retired `[multi_agent.routing]` table load with a warning;
  `config migrate` parks it under `[legacy]`. Review `[brain_router]` separately.

- With commit attribution set to `oxagent`, a human co-author trailer in the
  last trailer position was replaced by the OxAgent trailer. The hook now
  appends the OxAgent trailer once and keeps every human co-author.

- Windows PowerShell installs the published x64 NSIS setup executable instead
  of searching for an MSI. Git Bash source builds respect a short Cargo target
  directory and print the generated installer path.

- Output-capable process calls run in order rather than racing parallel reads.
- The composer shows the effective Low level for unsupported Off or Minimal
  pins on known Responses models. ChatGPT sign-out clears local tokens but
  keeps verified registration for reconnecting.
- Benchmark chat restores the previous prompt when tool admission fails.

- **The desktop frontend build uses a patched Vite.** GHSA-p4f5-76q4-ffq7
  (critical) allowed remote code execution through a network-exposed Vite dev
  server; `vite` moves from 6.4.5 to 6.4.6 in the desktop package and lockfile.
- **Swarm launch and child lifecycle.** Invalid launch overrides return 400
  before Git bootstrap, session tool opt-in, supervisor registration or queue
  persistence (#2386). Child indices are reserved across the single-call and
  wave launch paths so concurrent or resumed launches cannot collide (#2387).
  Schema v106 widens `swarm_children.status` to admit `max_iterations` and
  `cancelled` (the orchestrator's other terminal child phases now rebuild the
  table in place and survive) (#2382); desktop child cards settle from
  persisted status (#2381), interrupted and paused statuses read honestly
  (#2395), late event subscribers receive the terminal `swarm.completed` event
  (#2399), and finished workers in the delegation strip collapse into compact
  chips while live workers keep their own rows and Stop control (#2426). Grug
  delegation admission now resolves from one prompt-time gate so an armed
  session carries the roster preamble alongside the schemas, and parallel tool
  dispatch partitions a response into contiguous read-safe batches with
  per-invocation safety for read-only `process_exec` commands (#2379).
- **A writable child's edits survive a capture failure.** When Git cannot
  inspect, stage, commit or anchor a child's edits, the host no longer degrades
  to "no changes" and disposes the worktree; it skips disposal and reports the
  checkout path for recovery without advertising an apply artifact (#2398).
- **Consult coordinates its responders and failover ladder.** A result is
  credited to the provider that actually answered instead of the requested
  profile (#2401); the failover walk is re-resolved every round (#2396); local
  provider errors no longer penalize provider health (#2397); a timed-out
  consult no longer records a health success (#2390).
- **Benchmark and memory reads stay honest.** `recent_failures` and
  `failure_taxonomy` rollups report failed runs only, excluding live
  (`running`, `blocked`) and `cancelled`/`interrupted`/`canceled` runs
  (#2394); `benchmark_query` reads stay observational without abandoned-run
  recovery (#2391); session retention selects archived sessions by the archived
  flag rather than metadata presence (#2385).
- **ChatGPT subscription sign-in and Responses reasoning effort.** Subscription
  sign-in works again, a verified registration is retained across sign-out and
  reused on another host, and Responses-wire reasoning effort is sent as the
  nested `reasoning.effort` object (#2367, #2369).
- **Gateway bind probe and showcase fixtures.** The strict bind pre-flight
  skips free interface dials, so a black-holed tunnel interface no longer makes
  an unoccupied port look held (#2378). The offline showcase fixtures point
  their vendored imports at the shared three.js copy (#2363).
- **Desktop layout and accessibility.** Stacked compare panels stay scrollable
  and wrap their heads at narrow widths (#2431, #2402, #2419, #2427), long
  swarm specialist names and analytics hero controls wrap instead of
  overflowing (#2436, #2435), compare model names are in tooltips (#2430),
  analytics run links and the panel-tab close button have larger targets
  (#2442, #2424), the Command Center empty state matches the shared empty
  pattern (#2421), and swarm state, polling and events are isolated per session
  with a corrected Tauri event-envelope read for dictation's STT listeners
  (#2388, #2380).

## [0.5.2] — 2026-12-09

Instruction files became operator-owned, with a queue that opens as a pull
request; a model turn is bounded by silence instead of the wall clock; web and
MCP result content is labeled untrusted before it re-enters the prompt; and
three offline showcase benchmarks (**Harmonic Wonderland**, **Abyssal Bloom**,
**Clockwork Cascade**) ship with sample transcripts and Canvas artifacts.

Releases also ship only the desktop installers plus the source archive — no
standalone CLI archive (#2305). The full list, compatibility table and
verification live in the [0.5.2 release notes](docs/release-notes-0.5.2.md).

## [0.5.1] — 2026-12-05

### Added

- **A publish now builds its own release.** The **Release** workflow runs on the
  mirror's own publish push: it reads the version from the desktop manifest,
  creates the `v<version>` tag on the published commit, and builds the source
  archive, desktop bundles, and standalone CLI archives into one draft release.
  A digest that does not bump the version releases nothing; a missing required
  signing credential fails before any platform runner starts, and a publish
  without Apple credentials releases without the macOS bundle. See
  [what a publish releases](docs/releasing.md#what-a-publish-releases).

### Changed

- **The macOS bundle declares macOS 11 as its minimum.** `bundle.macOS` was
  absent, so Tauri used its default `minimumSystemVersion` of `10.13`, which sets
  `MACOSX_DEPLOYMENT_TARGET=10.13` for the whole build. whisper.cpp (via
  `whisper-rs-sys`) uses `std::filesystem`, and libc++ marks that API unavailable
  before macOS 10.15 — so the Apple Silicon release build failed with 20 errors
  in `ggml-backend-reg.cpp`. 11.0 is the right floor anyway: Apple Silicon
  hardware has no older macOS.
- **The shipped desktop build offers its update check.** The in-app check is a
  build-time opt-in (`VITE_OXAGENT_UPDATER_ENABLED`, read by `updater.js`), and
  the release workflow built the frontend without it — so every signed bundle
  would have shown Settings → Updates dimmed with "Automatic updates aren't
  available in this build." The workflow now sets the flag for the desktop build,
  which is what `docs/releasing.md` already said it did; source installs keep the
  check off.
- **The updater signing key is rotated and shared by both repos.** The desktop
  app embeds the public half of the key that signs update bundles, and this
  release carries a new pair; the private half is installed in the mirror's *and*
  the archive's `TAURI_SIGNING_PRIVATE_KEY`, so a build in either repo signs
  bundles the app trusts. A build installed before this change cannot verify a
  bundle signed by the new key, so it re-installs once — there are no published
  installs to migrate.
- **Voice dictation is macOS-only in this preview, and says so.** The composer's
  mic is dimmed and inert on Windows and Linux desktop builds, where no
  verified microphone path ships, instead of arming a control whose every click
  failed at capture time. The browser companion keeps its own speech engine on
  every platform, and ⌥V/Alt+V is released where dictation cannot start.

### Fixed

- **A benchmark cell's artifact now carries the library its page imports.** A
  cell's workspace *is* its fixture tree, so the vendored files sit at
  `<cell>/vendor/…` — but capture only looked under the brief's
  `fixtures/<ref>/…` path, so a jade-pagoda cell stored 17 HTML files and no
  three.js, and every preview opened blank. Capture now walks the nested path
  first and falls back to the cell root, and the jade-pagoda brief imports
  `./vendor/…`, the path that actually exists in a cell.
- **A page whose own files are missing no longer reports `renders`.** The
  render check resolves the `./`/`../` specifiers a page names (import map,
  import specifiers, `src`/`href`) on disk before starting a browser, and names
  the first miss instead of passing it. A page whose module import 404s used to
  pass because one line of hint text supplied enough pixel variance to clear
  the blank threshold.
- **A page with an import map is no longer reported as a syntax error.** The
  syntax gate parsed every `<script>` body as JavaScript, so the JSON inside
  `<script type="importmap">` failed with `Unexpected token ':'` — the exact
  pattern the jade-pagoda brief tells a model to write. Only JavaScript blocks
  (no `type`, `module`, `text/javascript`) are judged now; import maps and data
  blocks are left to the browser.

## [0.5.0] — First public source preview

### Highlights

- **OxAgent Desktop:** Chat with local or hosted models, review edits, browse
  project files, run commands, and preview your work in Canvas. Plan mode,
  approval prompts, and checkpoints help you control changes.
- **Grug Swarm:** Delegate independent work to agents in separate Git worktrees,
  then review their changes before bringing them back.
- **CLI and OxMark:** Use the same agent runtime from `oxagent`, or compare models
  on built-in and custom benchmark suites with OxMark.

### Availability and limitations

- Build from source using the [setup guide](README.md#get-started). Signed
  downloads and automatic updates are not part of this preview. Apple Silicon
  macOS is the primary desktop target; Linux and Windows are experimental.
- The browser companion is experimental. Pair only devices you trust, use HTTPS
  on a trusted network or private VPN, and do not expose the gateway to the
  public internet. See [browser access and device pairing](README.md#browser-access-and-device-pairing).
- OxAgent is source-available under the [OxPL-1.0 license](LICENSE).

### Upgrading from a development build

- If you used a build from before the OxMark-to-OxAgent rename, the app can
  migrate the old config and default database directories at startup when the
  new directories do not already exist. See [data locations and migration](docs/runtime-contracts.md#config).
