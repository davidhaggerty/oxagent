# OxAgent 0.5.2

Since `v0.5.1`, instruction files became operator-owned, a model turn is now
bounded by silence instead of wall clock, the paired-browser client finally streamed live,
the benchmark lab gained three offline showcase suites and artifact viewing, and the
desktop transcript was rebuilt around committed message ids.

This version was re-cut after its first publication: Harmonic Wonderland no longer ships a
supplied virtual-idol cast, so the installers, the source archive, and the mirror carry the
smaller fixture tree and template revision 5. The verification and commit list
below describe the pre-cut snapshot, not the subsequent release cut, notices,
macOS verification changes, fixture replacement and re-cut (#2358–#2362).

---

## Highlights

- **Instruction authority.** The harness now decides *what may speak as instruction*, and
  the answer is only reviewed material: a file git ignores, a file owned by another
  repository, a file under a hidden directory, or a file the run itself wrote mid-run no
  longer becomes the model's instructions. Every refusal is named.
- **Durable instruction writes are operator-owned.** Built-in writes to `AGENTS.md`,
  `SKILL.md`, `.cursorrules`, project memory, or the user instruction tier are refused in a
  repository's primary checkout; the desktop proposes them into a queue that becomes a pull
  request. `--yes` and `--full-access` supply no consent for these.
- **A turn is bounded by silence, not by the clock.** `max_turn_seconds` (default 1800)
  measures how long a model turn may go *without output*; a turn that keeps emitting text,
  reasoning, or tool calls is never cut. Local profiles get a ×3 base.
- **Web tools hold a trust boundary.** `web_fetch` resolves public-only by default, refuses
  URL credentials and HTTPS→HTTP downgrades, caps bodies at 5 MB, supports exact-host
  allowlists and per-call approval, and web/MCP output is labeled untrusted before it
  re-enters the prompt.
- **Benchmarks.** Three new offline showcase suites — **Harmonic Wonderland**, **Abyssal
  Bloom**, **Clockwork Cascade** — with a vendored three.js build shared by every showcase
  scaffold; Harmonic Wonderland's playable lead is authored in code rather than shipped as
  a model, so its fixture is the library and nothing else; cells expose their sample
  transcripts and captured artifacts (viewable in Canvas); scorecards report execution
  statistics.
- **Desktop transcript.** Live rows carry their own tool rows and per-row spans, history
  hand-off is keyed by committed message id, the raster rebuilds at a lull and on width
  settle, the Explorer holds one panel session, and the cost line reports tokens, cache, and
  time — never dollars.
- **Paired-browser client.** The bundled browser transport now carries the send stream's
  activity frames, so a phone or laptop shows live token text, live tool rows, and the
  approval card without a reload.

---

## New and changed — by area

### Instruction files and approvals

- Built-in patch calls that touch an instruction file are gated by **where the write lands**
  (#2341, #2344, #2345, #2348):
  - a repository's **primary checkout refuses the write outright** and names the way forward
    (a linked worktree branch, then a pull request);
  - a **linked worktree** writes through the ordinary patch approval, and the PR review is
    the standing consent;
  - the **user instruction tier** and **project memory** keep a one-time operator decision
    wherever they sit.
- The desktop turns a refused write into an **instruction proposal** in a queue that opens
  as a pull request (#2345, #2346, #2348); each proposal carries a receipt trail (#2344).
- **Injection authority** (#2353, #2354) applies four rules, cheapest first, to both the
  workspace brief and the mid-run injector:
  1. a path under a **hidden directory** of the workspace is tooling state, not convention;
  2. a **gitignored** file is excluded from review by construction;
  3. a file owned by a **different repository** (a nested clone, a vendored checkout) is
     that project's business — a *linked worktree of the same repository* still qualifies;
  4. a candidate is served only when git **tracks** it or when it is untracked but predates
     the run start, which refuses a file the run wrote through a path the write gates never
     see (`process_exec`, `git checkout`, an MCP server).
- Dropped files are named in the brief (`Not instruction (…): <path> (<reason>)`) and each
  on-demand refusal emits `oxloop.instructions.skipped` with its reason.

### Web tools and prompt trust

- `web_fetch` validates destinations at connect time through a public-only resolver,
  refuses URL credentials and HTTPS→HTTP downgrades, supports optional exact-host rules and
  per-call approval, keeps approved fetches same-origin, and caps the fetched body at 5 MB
  (#2341).
- Web and MCP results are marked as **untrusted** at persist and replay time; tool rows
  without a matching call, local text-tool results, and compacted recaps are no longer
  replayed as system instructions; MCP metadata stays out of the system prompt's textual
  tool index (#2341).

### Agent loop and models

- **Turn silence bound** replaces the wall-clock watchdog (#2329); a spent turn budget is a
  nudge, never a run verdict (#2322).
- **Per-turn text caps**: `turn_text_char_cap` (default 1,000,000 retained bytes; `0` uses
  the 8 MB host ceiling) with a per-profile override; overlong provider output is recovered
  instead of failing the turn (#2311).
- Local-model **reasoning continues across turn boundaries** (#2323); a reasoning spiral is
  named instead of being reported as an empty response (#2312); the failure-class stall
  guard no longer ends a working run (#2310).
- The tool surface accepts **interpreter-shaped tool names** and the bare `python` command
  (#2331).

### Desktop

- Cost lines report **tokens, cache, and time — never dollars** (#2350).
- Transcript: live rows carry tool rows with their own span (#2333); live-to-history hand-off
  is keyed by committed message id (#2335); the raster rebuilds at a streaming lull (#2343)
  and when the pane width settles (#2316); the live bubble seeds from the in-flight turn when
  attaching mid-run (#2309); the whole in-flight turn is kept for a re-attaching client
  (#2321); the live think-row clock is dated from the emitter's phase age (#2308).
- Compaction now works **through the context window only** (#2352).
- The Explorer holds **one panel session** with the transcript on screen (#2330), and opens
  a file the session workspace does not contain (#2318).
- The terminal's shell gets a real `TERM` (#2320).
- The thread menu's **Bench Mode** toggle is retired (#2351).

### Paired-browser client

- The browser transport carries every send-stream activity frame (`content_delta`,
  `tool_started`, `approval_requested`, …), matching the Rust shell's parsing (#2355). This
  is what makes the approval card, live text, and the composer unlock work off the desktop.

### Benchmarking (OxMark)

- Built-in template set is now `oxmark-14`, `long-horizon-agentic`, `jade-pagoda-garden`,
  `clockwork-cascade`, `abyssal-bloom`, `harmonic-wonderland` (#2307, #2324, #2328, #2338);
  five earlier templates were cut (#2315) and Kawaii Stage was added then retired (#2313,
  #2314). Harmonic Wonderland was redesigned around a supplied figurine and shipped as a
  single musical exploration template (#2339, #2340, #2342).
- Every showcase template is offered on the benchmark welcome (#2338); the definition view's
  overflow and reading order were fixed (#2306).
- Cells expose **sample transcripts and captured artifacts** (#2327); scorecards report
  **execution statistics** (#2325); the artifact store moved out of the masked config dir
  (dede79605); a page's import graph is captured before fixture assets (#2347); captured
  artifacts stay viewable — and say so when they cannot be (#2298); artifacts that import an
  unreachable host are refused (#2296); sandboxed artifact frames are served their cell's
  modules (#2300).
- Offline showcases vendor three.js r187, so no showcase needs the network (#2332).

### Swarm

- Direct-write children get the editing pair and the repo index (#2334); every child seat
  gets the repo index (#2336).

### Release, CI, and packaging

- Releases ship **only the desktop installers** plus the source archive; no standalone CLI
  archive (#2305). Linux and Windows desktop builds are documented as experimental (#2302).
- The macOS bundle declares a **11.0** minimum (#2303).
- Release/CI hardening: the plan job is a direct dependency of the desktop job (#2297), the
  preflight runs on any POSIX shell and skips codesign without macOS (#2299), and the Windows
  build tree is kept short enough for MSVC's file tracker (#2301).
- Dependencies: `serde_json` upgraded for RustSec advisories (#2326), and `serde` /
  `serde_core` / `serde_derive` moved `1.0.229 → 1.0.230` in both lockfiles (workspace and
  Tauri shell) to leave a yanked release behind (#2357).
- Housekeeping: two orphaned private-suite fixture trees dropped (#2317); the Jade Pagoda
  showcase docs refreshed (#2304); three frontend tests updated to the async panel and the
  panel scope stamp, which returns `npm test` to green (#2356).

---

## Compatibility and migration

- **Config:** no key was retired or renamed. New keys only, each defaulting to current
  behavior:
  | Key | Default | Meaning |
  | --- | --- | --- |
  | `[agent.loop] max_turn_seconds` | `1800` | Longest silence a model turn may have; every chunk re-arms it. Local profiles get ×3. |
  | `[agent.loop] turn_text_char_cap` | `1000000` | Retained UTF-8 bytes per answer/reasoning field; `0` uses the 8 MB host ceiling. Per-profile override via `behavior.turn_text_char_cap`. |
  | `tools.overrides.web_search.require_approval` | `false` | One-time operator decision before each call. |
  | `tools.overrides.web_fetch.require_approval` | `false` | Same, for fetches. |
  | `tools.overrides.web_fetch.allowed_hosts` | absent | Exact-host allowlist, including redirect targets; `[]` denies everything. |
  | `tools.overrides.web_fetch.allow_private_hosts` | `false` | Permit private destinations; every request then needs approval. |
- **SQLite:** schema `v102 → v103` adds the `turn_text_char_cap` columns. Non-destructive,
  applied in place on first start; no manual step.
- **CLI:** no command or flag removed or renamed. Clarified: `--yes` / `--full-access`
  auto-run ordinary approved work but supply **no** one-time consent for instruction writes
  or approval-gated web calls.
- **Desktop:** macOS 11 floor; Linux/Windows bundles are CI-built and not launch-tested on
  hardware. Signed in-app updates continue (`latest.json` + signatures).
- **Benchmarks:** a saved definition referencing a retired built-in template keeps its runs;
  the template itself is no longer offered.

## Known issues at audit time

None outstanding. The two red gates of the previous audit are both closed on the release
commit: the yanked `serde 1.0.229` advisory is cleared by the `1.0.230` bump (#2357), and the
three stale frontend tests are updated (#2356) so `npm test` is green.

## Verification performed for the pre-cut audit (commit `e30c92373`)

- `bash scripts/check-deps.sh` — **passes**: workspace (491 crates), desktop shell (611
  crates), frontend `npm audit` 0 vulnerabilities.
- `cargo fmt --all --check`, `cargo check --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — green.
- `scripts/check-worktree.sh`, `check-comments.sh`, `check-agents-md-size.sh`,
  `check-architecture.sh --enforce all`, `bump-version.sh --check` — green.
- Frontend: `npm test` **356 files / 4998 tests pass**, `npm run web:build` clean.
- Tauri shell: `cargo metadata --locked` resolves the shell lockfile.
- End to end on the paired-browser surface (isolated gateway + fake provider, WebKit and
  Chromium): approval card renders in ~780 ms without a reload, composer unlocks after Deny,
  live token text streams, denied write leaves nothing on disk — 12/12 checks.
- `scripts/verify-macos-release.sh` runs against the built app before the draft is published;
  clean-machine install and the signed updater check remain the operator's draft gate.

## Build

```bash
cargo build --release -p oxagent
cd apps/oxagent-desktop-tauri && npm install && npm run build
```

Artifacts: `OxAgent_0.5.2_aarch64.dmg` (primary, notarized), `OxAgent_0.5.2_amd64.deb`,
`OxAgent_0.5.2_x64-setup.exe`, `OxAgent_0.5.2-source.tar.gz`, plus `latest.json` and
signatures for in-app updates.

---

## Pre-cut audit snapshot (`v0.5.1..e30c92373`, 61 commits, newest first)

1. Move off the yanked serde 1.0.229 in both lockfiles (#2357)
2. Update three stale frontend tests to the async panel and scope stamp (#2356)
3. Carry the send stream's activity frames in the browser transport (#2355)
4. Scope instruction authority to the thread's own repository (#2354)
5. Keep gitignored instruction files from carrying authority (#2353)
6. desktop: compact through the context window only (#2352)
7. desktop: report tokens, cache, and time — never dollars (#2350)
8. desktop: retire the thread menu's Bench Mode toggle (#2351)
9. tools: instruction files change through a pull request, not a queue (#2348)
10. benchmarks: capture a page's import graph before fixture assets (#2347)
11. Desktop queue for instruction proposals (#2346)
12. Propose durable instruction writes instead of blocking on approval (#2345)
13. Make durable instruction writes one name set with a receipt trail (#2344)
14. Rebuild the transcript's raster at a lull in the stream (#2343)
15. Make Harmonic Wonderland a single musical exploration template (#2342)
16. Gate durable instruction writes and label external tool content (#2341)
17. Use Vita as the Harmonic Wonderland playable lead (#2340)
18. Redesign Harmonic Wonderland around a supplied figurine (#2339)
19. Offer every showcase template on the benchmark welcome (#2338)
20. Start Harmonic Wonderland at template version 1 (#2337)
21. swarm: give every child seat the repo index (#2336)
22. Hand live rows to history by committed message id (#2335)
23. fixtures: vendor three.js r187 in the four offline showcases (#2332)
24. swarm: give direct-write children the editing pair and the repo index (#2334)
25. Give the live bubble tool rows and each row's own span (#2333)
26. Accept interpreter-shaped tool names and the bare `python` command (#2331)
27. One panel session for the Explorer: the transcript on screen (#2330)
28. Bound a model turn by silence, not by its wall clock (#2329)
29. Add Harmonic Wonderland musical world benchmark (#2328)
30. Expose benchmark sample transcripts and Canvas artifacts (#2327)
31. Show execution statistics in benchmark scorecards (#2325)
32. Upgrade serde_json to fix RustSec advisories (#2326)
33. Add Abyssal Bloom procedural ecosystem benchmark (#2324)
34. Continue local model reasoning across turn boundaries (#2323)
35. Keep a spent turn budget a nudge, never a run verdict (#2322)
36. Keep the whole in-flight turn for a re-attaching client (#2321)
37. desktop: give the terminal's shell a real terminal type (#2320)
38. benchmarks: move the artifact store out of the masked config dir (dede79605)
39. desktop: open a file the session workspace does not contain (#2318)
40. Drop two orphaned private-suite fixture trees (#2317)
41. Rebuild the transcript's raster when the pane width settles (#2316)
42. Cut five built-in benchmark templates, keep four (#2315)
43. Remove the Kawaii Stage cutscene benchmark template (#2314)
44. Add Kawaii Stage dance-cutscene benchmark with a shared score (#2313)
45. agent: name a reasoning spiral instead of calling it an empty response (#2312)
46. Recover bounded model output and expose per-turn text caps (#2311)
47. agent: keep the failure-class stall guard from ending working runs (#2310)
48. Seed the live bubble from the in-flight turn when attaching mid-run (#2309)
49. Date the live think-row clock from the emitter's phase age (#2308)
50. Add Clockwork Cascade benchmark and offline fixture (#2307)
51. Fix the benchmark definition view's overflow and reading order (#2306)
52. release: ship only the desktop installers (#2305)
53. docs: refresh the Jade Pagoda benchmark showcase (#2304)
54. desktop: declare macOS 11 as the bundle minimum (#2303)
55. docs: say the Linux and Windows desktop builds are experimental (#2302)
56. ci: keep the Windows build tree short enough for MSVC's file tracker (#2301)
57. canvas: serve cell modules to sandboxed artifact frames (#2300)
58. ci: run the release preflight on any shell, and skip codesign without macOS (#2299)
59. benchmarks: keep an artifact viewable, and say when it cannot be (#2298)
60. release: make plan a direct dependency of the desktop job (#2297)
61. shared: refuse an artifact that imports a host the run cannot reach (#2296)
