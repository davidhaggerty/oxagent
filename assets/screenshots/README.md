# Desktop screenshots

Captured on 2026-12-01 from OxAgent **0.4.1090**, commit
`a2b562d7b13cd2f836381ab4e5aa3ba4d9edd2d0`. The `docs-release` worktree built
its frontend with `npm run web:build`, then embedded it with
`cargo build --locked -p oxagent` (`target/debug/oxagent`, SHA-256
`6d461de13a53e5f416e749c6666943e76be4d60181d8398b6ae684445937dccb`).
Every image uses that build, with a fresh profile and its own loopback port.
Playwright WebKit captured the bundled interface at 1480 × 940 with reduced
motion. These are browser captures of the bundled interface, not native shell
captures.

| Image | View |
|---|---|
| [`chat.png`](chat.png) | Dark theme: sample project chat alongside a real working-tree diff in Review |
| [`files-light.png`](files-light.png) | Light theme: Explorer renders the trail guide’s Markdown |
| [`canvas.png`](canvas.png) | Canvas renders the sample project’s HTML trail map alongside chat |
| [`benchmarks.png`](benchmarks.png) | Bench on a fresh profile: the built-in suite picker and no runs |
| [`swarm-board.png`](swarm-board.png) | Swarm activity during a run: two delegated tasks, two worker notes, and the live Wave channel |
| [`swarm-worker.png`](swarm-worker.png) | A worker’s thread after it edits the checklist; the sidebar lists both finished workers |
| [`swarm-run-view.png`](swarm-run-view.png) | The run view during a three-worker wave: one live card per worker with its own tool row, and the lead’s live turn beside them |

The sample files and replies are prepared for the demo. A scripted local
provider supplied the replies and tool requests; the running gateway created
the worker threads, handled the Wave channel posts, and ran the approved edit
in a separate Git worktree. The chat screenshot's diff was prepared in the
sample repo. The images are not evidence of model quality, hosted provider
connectivity, or benchmark scores. No personal conversations or credentials
are included.

`swarm-run-view.png` is a later capture: a development build captured on
2026-12-03. It is the replayable one: `scripts/drills/swarm-run-view-shot.mjs`
builds its sample trail-guide repo, drives a three-worker wave against the
scripted provider, and asserts the run view (a card per live worker, each card’s
tool row, the parent column, no settled card) before it shoots — so the image
cannot go stale against a surface that changed. The sample project’s other
threads are seeded placeholders for the capture.

## Archived pagoda showcase

These three captures show original model outputs from the `jade-pagoda-garden`
suite. They are historical examples, not captures of the current build.

| Image | Capture build | View |
|---|---|---|
| [`pagoda-glm-5.3-flash.png`](pagoda-glm-5.3-flash.png) | 0.4.876 | GLM’s garden in Canvas |
| [`pagoda-deepseek-flash.png`](pagoda-deepseek-flash.png) | 0.4.876 | DeepSeek’s garden in Canvas |
| [`compare-stage.png`](compare-stage.png) | 0.4.878 | Both entries open side by side |

The repository's [UI drills](../../apps/oxagent-desktop-tauri/scripts/drills/README.md)
include capture helpers for the Bench picker, Canvas, and the comparison view.
