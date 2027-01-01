# Live-validation drills

Reproducible end-to-end checks for the desktop smoke journey.
Each drill drives the **real rendered app** (vite dev harness) against a
**real gateway** with the fake OpenAI-compatible provider wired in — nothing
is mocked at the browser level except the throwaway session the drill creates
and deletes.

## Requirements

- The vite dev harness (auto-started by `npm run dev`, or the plain harness
  on `OXMARK_HARNESS_URL`, default `http://127.0.0.1:5173`). When it is
  started for an isolated drill lane, export `OXAGENT_GATEWAY_URL` to the
  lane's gateway — the harness otherwise proxies to `127.0.0.1:18789`, the
  port a running app gateway owns (and one a drill gateway may never share).
- A gateway with an agent profile pointing at the fake provider's port.
  Derive the isolated config with the shared generator, then start it:

  ```bash
  scripts/make-isolated-config.sh --dir /tmp/oxagent-drills --token <token>
  oxagent gateway start -c /tmp/oxagent-drills/config.toml
  ```

  (the generator's `Local` profile targets `http://localhost:1234/v1` by
  default — pass `--provider-port` to change it).
- A chromium binary for playwright-core (`npx playwright-core install chromium`
  — same requirement as `scripts/axe-audit.mjs`). Add
  `npx playwright-core install webkit` to run the parity lane (§ Engines).

## Running

Start the fixture, then run any drill:

```bash
npm run drill:fake-provider &     # OpenAI-compatible fake on :1234
npm run drill:dismiss             # smoke item 10 — durable error card + Dismiss
npm run drill:product-screenshots # captures assets/screenshots/benchmarks.png (needs an EMPTY benchmark lab)
npm run drill:swarm-run-view       # captures assets/screenshots/swarm-run-view.png — a three-worker wave, all cards live (run with --engine=webkit)
# node scripts/drills/hero-canvas.mjs — captures a Canvas hero frame from a benchmark cell's
# pagoda.html (HERO_SESSION_ID + HERO_URL/HERO_FILE + HERO_OUT; see the script header)
npm run drill:send-click          # smoke item 11 — Send enables on typing, sends on CLICK
npm run drill:details-intent # transcript-ui +4 — expanded thought survives every render cadence, and a live→persisted handoff carries the expansion
npm run drill:tool-identity # transcript-ui +5 — tool rows carry glyph + hue + raw-name badge + diff stat
npm run drill:transcript-links    # a model-written relative link opens the Explorer viewer (fragment stripped, shell never navigates), right-click on a web link opens the link menu
npm run drill:parallel-wave      # read-wave paint — TWO live tool rows at once in call order, survivor keeps running (run with --engine=webkit)
npm run drill:live-row-paint     # streaming paint — settled rows skip/paint-contain (content-visibility: auto), the live row must not (run with --engine=webkit)
npm run drill:delete-race         # smoke item 13 — mid-run delete settles the run
npm run drill:approval-floater    # smoke item 14 — axe audit of the live approval floater
npm run drill:sidebar-scale       # smoke item 12 — boot + search-flush timings at scale
npm run drill:sidebar-scale -- --seed 300   # same, seeded to ~300 threads (auto-cleanup)
npm run drill:fat-thread          # perf plan §1.4 — thread-open timings on a seeded ~800-message thread
npm run drill:fat-thread -- --messages 1600 --keep   # fatter thread, seed left in place
npm run drill:benchmark-temp     # smoke item 15 — run-launch temperature metadata is clean (no f32 expansion)
npm run drill:modal-focus        # smoke item 16 — modal focus moves in on open, returns on close (Esc/×/backdrop)
npm run drill:gateway-down        # smoke item 17 — dead gateway: error banner + Retry/Dismiss + Disconnected chip, clean second boot
npm run drill:send-gateway-down   # soak F10 — send while gateway down: visible error + draft restored + retry lands
npm run drill:run-crash-recovery  # smoke item 18 — mid-run gateway crash: recovery re-queues + completes the run
npm run drill:run-cost-line       # the run-cost line names the calls its rate covers — the live proof of the cohort clause
npm run drill:stopped-orphan # transcript-ui — an orphaned call (gateway killed mid-call) renders as a static stopped row, not a fake success
npm run drill:truncation-notice # transcript-ui — a truncated result renders counts + a Load-full-output notice; the spool load surfaces the omitted middle
npm run drill:keyboard-walk       # smoke item 19 — transcript keyboard contract: skip link, composer focus, summary reach + toggle
npm run drill:overlay-keyboard    # smoke item 20 — error banner + toast dismiss controls are keyboard-reachable
  npm run drill:posture-round-trip  # posture dial: set trusted via the real route → prose-only workspace send completes with zero holds → composer badge shows
npm run drill:settings-fail       # smoke item 21 — settings-modal load failure: closes, toast names it, re-open retries
  npm run drill:benchmark-journey   # benchmark lifecycle: wizard → launch → progress → scorecard → rename → comparison
  npm run drill:analytics-explorer-pagination # Analytics all-runs explorer: 160 seeded runs walk offsets 0/50/100/150 with no skipped band, short page hides Load more, double-click fetches one page
  npm run drill:providers-journey   # providers surface: connection discovery (error/retry) → save → return-layer contract
  npm run drill:settings-drill-return # Settings → Advanced power surfaces: labeled return control, Back lands on Advanced (dialog stays open)
npm run drill:settings-capture      # Settings tips/a11y capture: keyboard+hover tips, axe on the modal, re-tiered cards, Why disclosures (PNG evidence)
  npm run drill:benchmark-authoring # authoring modal: task add/move/remove, empty-prompt rejection, Save Draft, Save & Run
  npm run drill:benchmark-storage # Storage modal: the dry-run preview arms the purge, and an edit to the scope or the cutoff disarms it
  npm run drill:benchmark-run-delete # a run's delete sheet names the run it deletes (its model, its suite, when it started)
  npm run drill:benchmark-scorecard-identity # the scorecard's header names the run it shows (the model it measured, when it started)
  npm run drill:benchmark-fixture-read # both read surfaces (the definition drill-in, the scorecard's task panel) name the fixture a task runs in
  npm run drill:benchmark-gallery-identity # the gallery's columns name the run they hold (the operator's label, the model beside it)
  npm run drill:benchmark-rail-identity # the bench rail's run heads name the runs they hold (not the suite they share)
  npm run drill:benchmark-cell-pane-identity # a watched cell's pane names the run it belongs to (not the model twice)
  npm run drill:benchmark-run-name # the run wizard names the run it starts (the operator's own word, on the run)
  npm run drill:benchmark-save-as-new # "Save as New" leaves the suite being edited intact and lands a copy beside it
  npm run drill:benchmark-comparison-bar # the comparison bar names the runs it holds (not just how many)
  npm run drill:benchmark-command-center-tail # the Command Center's recently-ended tail names a finished benchmark cell by the task it ran (not the harness's prompt)
  npm run drill:benchmark-explorer-run-names # the analytics all-runs explorer names each run (its model, not the suite it shares with the row above)
  npm run drill:benchmark-unlock # a locked suite's "Delete runs…" unlock deletes its RUNS — the suite survives and opens in the editor
  npm run drill:benchmark-comparison-identity # the comparison's columns name the run they hold (its model or the operator's label), not only the suite
  npm run drill:benchmark-wizard-keyboard # keyboard-only launch: Tab/Enter the whole wizard, Esc exit, run lands
  npm run drill:providers-keyboard       # keyboard-only providers: gear → connection form → detect → save, Esc return
  npm run drill:review-diff         # Review tab: fetch-on-open, correct gutters, a write's own diff in its cell + its file chip
  npm run drill:files-image         # Files tab: an image DECODES in the viewer (raw-bytes route), a non-image binary keeps the fallback, a view_image call's chip opens it
  npm run drill:files-audio         # Files tab: audio PLAYS in a native <audio controls> over a blob URL, the bytes decode, a repaint does not restart the track, a non-audio binary keeps the fallback
  npm run drill:explorer-journey    # Explorer tab browse-and-open: launcher registry, tree expand (lazy children, two levels), file open → viewer, tab round-trip fidelity, refresh + reload keep expanded dirs loading, collapse persists
  npm run drill:dock-registry       # Dock container chrome: multi-tab strip, close cascade (active → next, middle-click, last closes panel), panel close clears the viewer, float detach + every return path, reload closes it all, float resize (title-bar reposition, corner grows both axes, edge grips one, min floor, persistence across re-open)
  npm run drill:dock-resize         # Panel resize live: separator aria contract, drag clamps 220/460 + 320/720, keyboard ±24/Home, double-click reset, reload persistence, vw caps at the 1120px window, legacy inspectorW migration, vw-cap layer sync at the 1000/1360 tiers
  npm run drill:sidebar-narrow      # Sidebar narrow-width fallbacks: at the 220/259 clamps search+rows+footer fit and pills are icon-only, at 300 labels return, at an 800px window the sidebar collapses to the activity rail
  npm run drill:syntax-census       # Syntax highlighting across surfaces: Swift/JS/HTML/XML/TOML/GraphQL/Proto/CSS fixtures through Files (small + ~1,600-line), Review, live + persisted transcript fences, the tool-output ANSI palette (live + persisted) + its truncation seam (a cap-breaking payload read through the persisted head+tail splice), repaint survival, light theme — token spans + DISTINCT computed colors, both per sampled token class and per EVERY emitted class (evidence in .oxagent/syntax-highlighting-evidence/<engine>/)
  OXMARK_CENSUS_TARGET=dist npm run drill:syntax-census   # the same census against the PRODUCTION bundle the gateway embeds (compile-time include_dir!, so rebuild the gateway after `npm run web:build`) — the shipped-pipeline parity lane; evidence lands under <engine>-dist/. The interactive legs resolve the run's approval through REST (see below).
  npm run drill:menus-batch         # context menus beyond thread: item sets + danger placement per kind
  npm run drill:menu-anchor         # popup GEOMETRY: right-click at the cursor, keyboard/kebab anchors, viewport clamps, slash list
  npm run drill:popup-anchor        # popup GEOMETRY, rest of the census: app-settings gear, pills, @/# pickers, floaters, banner, toasts, float windows, canvas host
  npm run drill:project-journey          # New Project end-to-end: modal modes, invalid names, live path preview, rail grouping, group +/pin/right-click, existing-folder bind (shimmed picker)
  npm run drill:ios-viewport        # the phone web view fits: iPhone portrait+landscape under touch emulation — document/shell fit, 16px input floor, long-model-id pill, drawer open→select-close, clipped-scroll self-heal, and the Settings (Basic + Advanced) and Providers sheets fitting their pane; desktop pass pins 13px and the side-by-side row
```

Env overrides (all optional):

| Env | Default | Meaning |
|---|---|---|
| `OXAGENT_GATEWAY_URL` | `http://127.0.0.1:18900` | gateway base (the isolated-lane port `make-isolated-config.sh` derives — never 18789, the operator-default port the app's gateway holds) |
| `OXAGENT_GATEWAY_TOKEN` | — (required) | gateway token; `scripts/make-isolated-config.sh` prints one |
| `OXMARK_HARNESS_URL` | `http://127.0.0.1:5173` | vite harness |
| `OXAGENT_PROVIDER_PORT` | `1234` | fake provider port (drill + fixture) |
| `OXAGENT_DB_PATH` | — | sqlite DB → delete-race + benchmark-temp + benchmark-journey + keyboard-walk row-level asserts |
| `OXAGENT_GATEWAY_LOG` | — | gateway log → delete-race FK-WARN count |

**Folder picker in the web harness:** there is no native `pick_project_folder`,
so the shim returns `localStorage["oxagent.pickProjectFolder"]` (unset =
cancelled). Drills pre-seed that storage key before clicking Choose…; see
`project-journey.mjs`. It is a browser storage key, not an environment
variable.

Each drill prints `LIVE VALIDATION PASSED` and exits 0 on success; any
assertion failure throws (non-zero exit). Drills create a throwaway session
and delete it on exit, so the gateway DB stays clean.

**Footgun guard:** the app talks to the gateway through the harness's
`/__tauri_gateway` proxy, whose target is fixed at vite server start
(`OXAGENT_GATEWAY_URL`). If the running harness targets a different gateway than
`OXAGENT_GATEWAY_URL` (e.g. a leftover onboarding gateway), every app-side call
fails while the drill's own API calls succeed. `launchApp` probes the proxy
path with the drill token and fails fast with a clear message — restart the
harness without the override to fix.

**One UI, no interface level:** the app boots a single calm UI — every footer
control (model picker, Agents pill, context gauge, the ⋯ overflow) renders for
any drill, and `launchApp` seeds only the token + selected session. The old
`oxagent.uiLevel` switch was removed; there is nothing for a drill to opt into.

For ordinary Grug delegation, open `.agents-pill` and select
`[data-action="set-agents-mode"][data-value="on"]`; that keeps the normal
chat Send path. For a deliberate Swarm launch, select
`[data-action="arm-swarm-launch"]` instead. **Workers & permissions…**
opens the Workers modal (`data-form="swarm-settings"`).
`node scripts/drills/grug-delegations.mjs --engine=webkit` checks the ordinary
chat path, the Delegations openers, and saved cards after a reload.

For one-shot Auto, type `/auto-pick-model-for-turn` into the draft (the arm is
session metadata `oxagent.route_next`, consumed by the next send; see
`auto-router.mjs`). Drafts and temperature are in `details.composer-overflow`.

## Engines: chromium by default, WebKit for rendering parity

Every drill drives the same app the shell ships, and the shell ships
**WKWebView** — but the drills launch **chromium** (bundled, headless-friendly,
fastest to iterate). Engine choice resolves in one place
(`scripts/drills/engine.mjs`): `--engine=<chromium|webkit>` on the command line,
else `OXMARK_DRILL_ENGINE`, else chromium. An unknown value fails loudly instead
of quietly running the default and reporting a pass for a lane that never ran.

```bash
npm run drill:keyboard-batch -- --engine=webkit
OXMARK_DRILL_ENGINE=webkit node scripts/drills/slash-gauntlet.mjs   # loops rotate without an argv
npx playwright-core install webkit                                  # once per machine
```

**The DOM-heavy set is the parity lane** — `keyboard-batch`, `menus-batch`, `syntax-census`, and
`project-journey` (through `launchApp`) plus `slash-gauntlet` (through
`launchDrillBrowser`, since it owns its own gateway and token). Run that set
under `--engine=webkit` before shipping a frontend rendering change; that is the
standing engine gate. The other drills stay on their direct chromium import
until touched.

`parallel-wave` is the read-wave paint gate: it folds two `tool_started` frames
through `state/streaming.js` and asserts, in the page, that both running rows
paint in call order without overlapping or being covered, that the first
completion leaves the survivor live, and that the running label follows it. Its
frames are synthesized on purpose — a live run cannot hold two read rows open
(a `Parallel` tool finishes in milliseconds; only `process_control wait` blocks,
and it needs a background job first), so racing that window would flake the gate
instead of testing the paint. Run it `--engine=webkit`: two spinners at once is
a layout/compositing question, which is the one thing happy-dom cannot answer.
Both engines are green.

`live-row-paint` is the streaming-paint gate: settled transcript rows opt into
`content-visibility: auto` (perf W4.4), and the LIVE row must not. That pass
makes a row its own skip/contain paint region, and a row whose text grows on
every delta crosses the boundary over and over; each skip→render transition
re-rasterizes the whole row, and a separately rasterized region loses the
ordinary path's subpixel antialiasing — the bubble's prose reads bold and then
normal again on the next paint, which is the operator's "randomly goes bold then
unbolding" flash. The drill needs no gateway, token, or run: it loads the
SHIPPED stylesheet against the markup `render/chat.js` emits and asserts the
engine resolves the cascade (`auto` on history, `visible` on `.streaming`), then
the negative control is one keystroke away — drop the `:not(.streaming)` and it
fails on the live row. Run it `--engine=webkit`; both engines are green.

**The tiers, honestly:**

| Tier | Engine | Catches | Blind to |
|---|---|---|---|
| `npm test` | happy-dom | logic, state, render strings | everything engine-shaped: no layout, no real CSS, no parser |
| drills (default) | Playwright chromium | interaction, DOM/patch behavior, geometry | WebKit-only parser and compositing behavior |
| drills `--engine=webkit` | Playwright WebKit (pinned build) | the engine family the app runs: HTML parser, JavaScriptCore, compositing core | behavior that tracks the macOS WebKit **build** |
| real app (`npm run dev`, memprobe harness) | system WKWebView | the exact engine the operator runs, graphics path included | — (not CI-able) |

Playwright's WebKit is the same engine family as the shipped webview, not the
same build: engine-divergence classes (a parser quirk, a JavaScriptCore throw a
V8 pass never hits) surface in the lane; macOS-build-specific behavior — the
IOSurface recycle pool behind the webview memory work — surfaces only in the
real app.

## Smoke journey mapping

| Smoke item | Drill | Shipped in |
|---|---|---|
| 10. durable error card + Dismiss survives navigation | `dismiss.mjs` | #316 |
| 11. Send enables on typing; CLICK send streams to completion | `send-click.mjs` | #317 |
| 12. sidebar scale — boot + search-flush timings | `sidebar-scale.mjs` | #319 |
| 13. mid-run delete settles the run, no FK WARNs | `delete-race.mjs` | #321 (gateway) / #329 (CLI) |
| 14. live-run approval floater passes axe | `approval-floater.mjs` | #324 |
| 15. run-launch temperature metadata is the clean rounded value | `benchmark-temp.mjs` | #363 |
| 16. modal focus moves in on open; returns to the page on close (Esc/×/backdrop) | `modal-focus.mjs` | #369 |
| 17. dead gateway boot: error banner + Retry/Dismiss + Disconnected chip render, no page errors on the second boot (stored settings) | `gateway-down.mjs` | #370 |
| 18. mid-run gateway crash: startup recovery re-queues the run, all cells evaluated | `run-crash-recovery.mjs` | #375 |
| 19. transcript keyboard contract: skip link first, composer auto-focus, summary reachable + toggles | `keyboard-walk.mjs` | #376 |
| 20. error banner + toast dismiss controls keyboard-reachable with rings; Enter dismisses | `overlay-keyboard.mjs` | #379 |
| 21. settings-modal load failure: modal closes, error toast names it, re-open retries | `settings-fail.mjs` | this PR |

`drill:providers-keyboard` closes the K column for the providers connection
journey: gear by Tab, Enter-opened menu and modal (focus moves in), the
connection form fields, Detect Models, and Create Connection — all Tab/Enter
only — plus the keyboard path of the #655 return-layer contract (Escape from
the connection form returns to the same provider view).

`drill:benchmark-wizard-keyboard` closes the K (keyboard-complete) column for
the benchmark launch wizard — the whole journey driven with Tab/Enter only, no
mouse: tab focus moves into the wizard, Enter selects the model (Launch
gating reacts), the samples field and Launch button are tab-reachable, Enter
launches, and Escape exits a clean wizard. Requires the seeded benchmark.

`drill:benchmark-authoring` maps to the ui loop's matrix row "New Benchmark
authoring modal": id auto-derivation, task add/move/remove, the empty-prompt
rejection error state (modal stays open), Save Draft (persist + close + list
refresh + row-level truth), and Save & Run (Auto) (create + launch + terminal
run). Creates and deletes its own throwaway definitions (runs cascade).

`drill:providers-journey` maps to the ui loop's matrix row "providers wizard"
(#655/#656 defect class): connection form fields, classified discovery error
against a dead endpoint, the error Retry re-running the CONNECTION discovery
(guards a dead-button cross-wire), Retry-to-success, save + toast + row-level
persistence, and the drill-down return layer restoring the EDIT view (not the
blank Add form). Creates and deletes one throwaway shared connection.

`drill:benchmark-journey` maps to the ui loop's workflow-coverage matrix row
"benchmark lifecycle" (not a smoke item — it owns the full journey: launch
wizard gating, run-card lifecycle, scorecard detail, label rename round-trip
with row-level truth, two-run comparison matrix). Requires `oxmark-14` seeded;
creates and deletes its two throwaway runs.

`drill:run-cost-line` maps to the ux-analytics loop's card 6 (also not a smoke
item — it owns the transcript's run-cost line, the surface with no live proof
at all). It sends one run whose FIRST provider call reports no usage (the fake
provider's "cost please" beat: a `glob` tool call whose response carries no
terminal usage chunk) and asserts the rendered line's rate AND its coverage
clause — "<rate> tok/s (1 of 2 calls measured)" — plus the invariant over every
usage line it observed: a rate never renders without the calls it covers. The
line it reads is the PERSISTED one (the gateway's reduction of the run's own
usage frames), because the live bubble's line dies with the stream.

`drill:menu-anchor` and `drill:popup-anchor` are the popup-GEOMETRY pair:
every
menu/dropdown/overlay is measured with `getBoundingClientRect` against the
anchor its positioner is supposed to honour, with both rects printed on
failure, plus an `elementFromPoint` occlusion probe for "rendered but covered
by another pane". menu-anchor owns the context menu's cursor/keyboard/kebab
anchors and the slash list; popup-anchor owns the CSS-static dropdowns, the
`placeFloatingDropdown` family (`@`/`#` pickers, both the below and flipped
branches), the composer pill popovers, the overlay stack (floaters, run
banner, toasts), float windows, the canvas viewport host, and the
`benchmark-run`/`benchmark-definition` context kinds. Measure at the app's
minimum window (1120x720, from `src-tauri/tauri.conf.json`) — the census's
520px-height state is below what an operator can resize to and is reported as
a note, never asserted. Both drills read rects only after the `fade-in-up`
entry animation settles (`rectOf` awaits the element's animations);
measuring mid-flight reads 8px low.

`OXMARK_DRILL_ENGINE=webkit` runs either drill through WebKit instead of
chromium — the shipped shell renders WKWebView, so the geometry contracts are
engine-verified there too (`npx playwright-core install webkit` once; a
missing browser fails loudly, which is why the rotation is opt-in). Both
drills are green on both engines. popup-anchor's benchmark-kind legs need a
definition in the scratch gateway (`oxagent benchmark create --template
oxmark-14 -c /tmp/<fixture>/config.toml`) and SKIP without one.

Re-run the relevant drill after a change merges to `origin/main`; the drill's
own assertions are the record.

## Why not part of the axe matrix?

`approval-floater.mjs` audits a surface (the mid-run approval floater) that
only exists while a run is live and an approval is pending — the committed
matrix (`axe-audit.mjs`) is provider-less by design. The drill IS the durable
gate for that surface.

The axe matrix (`npm run audit:a11y`, `scripts/axe-audit.mjs`) shares the
drill env contract (`OXAGENT_GATEWAY_URL` / `OXAGENT_GATEWAY_TOKEN`) and adds:

| Env | Default | Meaning |
|---|---|---|
| `OXMARK_HARNESS_URL` | `http://127.0.0.1:5173` | vite harness — **wins over the port when both are set** (the gate prints which one it used, plus the stylesheets the page loaded) |
| `OXMARK_HARNESS_PORT` | `5173` | vite harness port — the CI-invoked form; ignored when `OXMARK_HARNESS_URL` is set |
| `OXMARK_AUDIT_MODE` | — | `empty-benchmarks` audits the zero-benchmark onboarding surfaces instead of the kebab/scorecard ones (a second, benchmark-less gateway — CI runs one per mode) |
