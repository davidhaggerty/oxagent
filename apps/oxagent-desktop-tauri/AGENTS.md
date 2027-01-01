# OxAgent Desktop — Agent Context

Tauri v2: vanilla JS in `src/`, Rust shell in `src-tauri/`. Platform rules:
[root guide](../../AGENTS.md); see the [desktop surface contracts](../../docs/runtime-contracts.md#desktop-surface-ownership).

**Build & test** (here):

```bash
npm install
npm run dev            # vite dev server + Tauri window + its gateway
npm run dev:isolated   # same, beside the installed app (…/oxagent-dev, 18790)
npm test               # Vitest (happy-dom) — tests are src/**/*.test.js
npm run web:build      # frontend-only production build
npm run build          # full production Tauri build
```

**Three frontend rules:**

1. **Render through `patch(root, html)`** (`render/_internal.js`, morphdom) — never
   `innerHTML=`. Panels return HTML strings; the patch keeps focus, scroll, and
   open menus alive across re-renders. An OPERATOR-owned control carries
   `data-live-state-key`, so the patch skips it while the incoming template
   keeps that key.
2. **Paints pick the narrowest render scope that covers their target** —
   `transcript` < `chat` < `session` < `full` (`state/render-scheduling.js`),
   upgrade-only, never downgrade; a rail tick paints two panes, a thread open three.
3. **Streaming text advances every delta paint, never on parse completion**
   (`lib/markdown-blocks.js`): a live row's parse covers only the tail past its
   frozen prefix; the body composes from that boundary, formatted per paint —
   identical dirty vs parsed. Live text patches skip only verified frozen DOM
   siblings (`patch`'s `afterChild`); wider paints reset that boundary. Seals
   parse whole and drop the state.

**The transcript owns its children.** The pane patches its own root, skipping identical HTML; live content (canvas/terminal iframes) mounts outside the patch cycle — re-inserting reloads it. Details: § Desktop surface ownership.

**Webview memory guardian:** streaming repaints exhaust WebKit's IOSurface pool; recycle the web process at the next cheap moment (time/footprint armed), never mid-run or with a live draft. Details: § Desktop surface ownership.

## Frontend contracts

Detailed surface ownership: `docs/runtime-contracts.md` § Desktop surface ownership.

- `state/` and `render/` are one-concern modules; `actions/` owns delegated handlers.
  Tests co-locate as `src/**/*.test.js`; shared helpers: `src/test/_harness.js`.
- Preserve the calm one-row composer (`composer-one-row.test.js`): armed modes,
  Stop, approvals, and queued steering must remain reachable. Dictation is
  macOS-only (`desktopDictationAvailable`). Explicit session
  picks override inherited worker settings; untouched worker dials inherit.
- **ChatGPT plan sign-in is one credential with two controls**
  (`render/providers.js`): Sign out removes local tokens but keeps verified
  registration for reconnecting. Show it only while a credential is stored.
- **Disabled transports:** preserve the disabled selection on edit. No automatic
  discovery or implicit provider switch. A linked profile uses its connection.
- **Thinking picker:** display the effective Responses level when a retained
  Off or Minimal pin maps to Low. Preserve the pin for other models.
- **Mid-run Send is one pill, two behaviors** (`state.sendWhileRunning`,
  Settings → Advanced): a Send while a run is live takes the stored pick —
  interrupt (stop the run, deliver right after, partial output kept) or queue
  (leave the run alone, deliver at its natural end) — and the other stays one
  gesture away mid-run (hold Send; ⌘Enter stays Steer). Both behaviors queue;
  only the stop differs. Dispatch and the tooltip use the same resolver.
- **Grug swarm is Off/On, not a dispatch mode** (`render/swarm.js` + `state/core.js`):
  unpinned chats inherit Settings → Advanced → Grug Swarm by default
  (`swarmConfig.default_on`, off unless set). Use Settings default restores
  inheritance via `surface: auto` without changing workers. Both states take
  the ordinary Send path — Off writes
  `oxagent.grug_roster.surface = off` (which also retires a stale
  `oxagent.swarm_tools` launch stamp, so an explicit Off beats old launch
  metadata), On writes `on`. Neither forces a worker, a planning turn, or git. A
  deliberate launch is the popover's "Run as Swarm…" quick action
  (`getSwarmLaunchArmed`/`setSwarmLaunchArmed`, transient, one Send long) — never
  a persisted third mode. Worker tuning and permission arms live under the
  popover's Advanced section. Save worker ceiling PATCHes gateway max_workers
  separately from thread slots (default ceiling 64, maximum 2048).
- **Swarm ownership:** `state.swarms` keys launches by session; `state.swarm`
  projects the selected thread. Bind callbacks to the original launch object.
  Retire polls per session, never on navigation alone.
- **Every nested swarm-child row carries its own status**
  (`render/nav.js::childRunStatus`): the shared running indicator while that child
  is live, then a quiet text status (Done / Failed / Out of turns / Interrupted /
  Stopped) from `SessionInfo.last_run_status`. Never the parent's activity, never the selected
  chat, never a guessed Done, and the field rides `cachedSessionsSig` so the row
  repaints without a session-list refresh.
- Reasoning is one collapsed row, never auto-expanded; collapsed live rows mount
  no body. Parse on expansion/seal in the markdown worker, never per delta.
- One session context frame (`state/context-usage.js`) feeds all context displays;
  never invent a second cache. Run-activity counters update text nodes, not renders.
- Goal controls follow status/park reason; typing never revives parked goals.
  Iteration boundaries are system/harness marks, never user bubbles.
- Subagent events stay out of the parent bubble; show child activity/approvals in
  the shared child-card surfaces. Fold chat workers immediately; batch previews
  and tools across workers at 32 ms, scoped to mounted cards. Approvals and
  lifecycle changes bypass the batch. Slash recognition belongs to `render/slash-ink.js`.
  One Delegations float merges the selected thread’s saved worker records with
  live cards; saved rows cannot imply liveness (§ Desktop surface ownership).
- **Tool-row groups** (`render/tool-group.js`, Settings → Advanced
  `state.toolRowGroups`, on by default): consecutive same-category calls fold
  under one labeled row — Explore (read/grep/glob/view_image/listen_audio), Build
  (patch family): summary carries family glyph, bucket count (files · images ·
  clips · searches · lists), summed +N −R, failures; child cells on a left rail.
  Off restores the flat per-call wall; singles and live rows always stay flat; a
  fold never hides a failure.
- **New-thread Full Access default** (Settings → Advanced,
  `state.fullAccessDefault`): a create-time preference, never a mode — every
  thread created in the app is stamped with the pill's own pair
  (`api.js::armNewThreadFullAccess` → `setFullAccess`) and its pill re-derives
  from server truth. Existing threads, CLI runs, swarm children, and benchmark
  cells never read it.
- **Consult switch** (Settings → Advanced, `state.consultSettings`): the
  `[consult] enabled` config key behind a server PATCH
  (`/api/v1/consult-settings`, config reload). Off by default (opt-in);
  loaded when Settings opens and stays readable while off so the switch can
  turn it back on. Off unregisters the `consult` tool for new runs; it is
  global, never a per-session mode.
- Theme follows the live system setting when selected; reduced-motion remains
  authoritative. Global mute gates synth, OS banner, and push without overwriting
  the underlying completion-sound preference.
- **Rendered links open directly** (`actions/links.js`): the webview IS the
  app shell, so a click on an `a[href]` is claimed. A plain click on a loopback
  http(s) link opens it in the Canvas when Canvas is enabled (an open tab at
  that URL is focused, never forked); anything else opens in the browser;
  modified or middle clicks always go to the browser. Right-click opens the
  link menu: Open in Browser, Open in Canvas (loopback + Canvas enabled), Copy
  Link. An anchor's `target="_blank"` has no window to open here, so a link
  must never be left to navigate the shell. A schemeless href is a workspace link
  (`[README](README.md)`): its click opens the file in the Explorer viewer,
  ⌘/Ctrl-click reveals it, `..` never resolves.
- **Workspace paths in prose reveal** (`lib/markdown.js` tags, `actions/links.js`
  resolves): inline code that reads as a workspace path reveals the file in the
  platform file manager; ⌘/Ctrl-click copies the absolute path. The literal join
  is tried first; a name that reads right for a subtree but not from the root
  (`agent/src/x.rs` for `crates/agent/src/x.rs`) then falls back to the
  `@`-mention file index (`GET /project/files`), shallowest suffix match wins. An
  absolute path outside the workspace is refused with a toast; `..` never tags.
- **Benchmark compare stage** (`actions/compare.js`): one run, one live artifact panel per
  captured HTML sample in a full-screen stage — mounts OUTSIDE the patch cycle
  (iframes must not re-mount); ⤢ opens one panel larger, ↗ Canvas docks it. The
  panels ride per-tab ticket routes via `pushBenchmarkArtifactTab` (quiet push:
  tab + ticket, no dock open, no canvasEnabled gate — the stage renders its own
  iframes).
- **Bench tab order + compare scope** (`render/benchmarks/lab-panel.js`,
  `gallery.js`): the panel runs Definitions → Queue → Recent runs → Leaderboard,
  so the suites an operator came to run open the tab and the derived model
  average closes it. A run's Compare button opens the side-by-side on THAT run
  (`data-scope="run"`, one column per model lane, `data-run` naming it); "All
  runs" is an explicit chip offering the suite history, and both chips carry
  their cell counts. An unscoped `compare-task-artifacts` click means the
  history, never a guessed run.
- Restore the previous prompt if benchmark tool admission fails; report
  uncertain state if restoration also fails.
- **Benchmark authoring is chat-first** (`actions/benchmark-authoring.js`,
  `actions/sessions.js::createThread`): `new-benchmark` opens a fresh thread
  armed with the benchmark-engineer prompt + domain tools (one `createThread`
  call, composer focused on the create prefill) — the welcome's primary tile
  and the header CTA. `new-benchmark-form` ("Build by hand") and a definition's
  `edit-benchmark` open the editor modal; `refine-benchmark-in-chat` names the
  suite by id (a locked suite saves a new id); the editor's only chat handoff
  is `describe-benchmark-in-chat`, carrying the text into a new thread.
- **Right dock** (`SIDE_PANEL_TYPES`: Canvas / Review / Explorer): launcher
  grid as the empty state, a `+` on the strip, Float/Close as words, and the
  handle flipping (`«` closed, `»` open). Explorer holds the workspace tree +
  file viewer as ONE tab; the sidebar is threads-only. A patch row's file chip
  opens that call's own diff; a live row re-reads the tail once first.

## Rust shell (`src-tauri/src/`)

`main.rs` finds the `oxagent` binary (bundled resource; dev fallback
`target/release`), verifies 18789 answers `/health`, kills the child on exit
(`--parent-pid` arms `gateway::parent_watch`). `manager.rs` supervises the
gateway, `proxy.rs` the TCP proxy (660 s long sends, 30 s otherwise), `events.rs`
the Tauri channels — one live stream per `(kind, path)` (global cap 32), drains
stop at terminal frames, and activity deltas coalesce in a 16 ms window carrying
a `delta_coalesced` count. `gateway_watch.rs` probes `/health` every 15 s and
recycles a dead or wedged child after 3 misses (TERM → bounded SIGKILL; stacks
captured to `gateway-hang-<ts>.txt`); a healthy listener is kept only when it is
the app's own supervised child — never adopted. Plus `remote.rs`,
`client_mode.rs`, `terminals.rs`, `capture.rs`, `clipboard.rs`, `haptics.rs`,
`recycle.rs`, `webview_memory.rs`, `gateway_log.rs`, `fd.rs`, and `diagnostics.rs`
(`shell.log` + the 60 s fd telemetry sampler). Full contracts: § Desktop surface
ownership.

## Gateway dev loop

- **Gateway-linked Rust changes need a fresh binary and process.** With operator
  permission to rebuild/relaunch, run `prepare:gateway` before relaunch
  (`dev:quick` skips it); the script runs the candidate binary's `config check`
  against the target profile before staging — explicit-binary and skip-build
  paths included. A failing check BLOCKS staging; it never runs migration itself.
- **Config schema changes must pass the root live-config compatibility gate before
  rebuild/relaunch.** Migrate and validate the actual desktop profile with the
  new code; a passing isolated profile or edited example does not validate live
  config. Block deployment if migration is unverified; never overwrite live with
  dev defaults.
- **Isolated dev:** `npm run dev:isolated` (`OXAGENT_CONFIG_DIR` + `OXAGENT_PORT`,
  18790, fresh profile — re-enter provider keys once). **Frontend-only:**
  `npm run web:dev` (dev shim; the shipped browser path is the `src/web/`
  transport). **ing hazard:** `npm run dev` HMR feeds the operator's real
  window — build/verify in `dev:isolated`; launch aliases never `git switch`/`pull`.

## Canvas panel

Operator-controlled localhost browser + artifact surfaces; dead ports hold a waiting
card (never a WebKit error page). The agent starts that server (first free port
from 4173, bind 127.0.0.1), keeps it running, and calls `canvas show_url` — a
`show_*` for the viewed session opens/focuses the panel on the pushed tab (a
background session never hijacks the view). `show_url` reuses an open browser
tab at that URL; `tab_id` repoints one in place. Opening the panel on a session
with no tabs installs a client-only preview tab (never persisted) that mints a
real tab on first navigation. Every tab wears browser chrome; `html` artifacts
ride the artifact route's own CSP. A benchmark cell's page is addressed so its
own relative imports (a vendored three.js) resolve through the same ticket.
Details: § Desktop surface ownership.

## Shell surfaces

Auto-updater, device pairing (**Arm Pairing** to show a single-use, two-minute
QR/link; no idle polling; HTTPS by default; one revocable device at a time;
Mac-to-Mac entry disabled), read-only viewer presence, and gesture-gated web
push. See § Desktop surface ownership.

## Verification

Run `npm test` and `npm run web:build`. For shell checks on a fresh clone,
run from the repo root:

```bash
node scripts/prepare-release-resources.mjs
touch apps/oxagent-desktop-tauri/src-tauri/resources/oxagent
```

Empty gateway placeholder: checks only, not packaging or launch. In `src-tauri/`:
`cargo check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
`npm run audit:a11y` runs axe.
Live-validation drills: `scripts/drills/` (read its README first; `--engine=webkit`
is the rendering parity gate). Perf HUD (Alt+Shift+D) before proposing
compositor/virtualization work. Details: § Desktop surface ownership.
