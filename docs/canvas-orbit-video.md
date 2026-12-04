# canvas-orbit-video — side-by-side orbit videos of HTML artifacts

`scripts/canvas-orbit-video.mjs` is the agent-callable form of the pagoda
workflow: give it N labeled HTML pages and it captures each one through a full
360° pointer-dragged turn in a headless Chromium, then cuts ONE labeled
side-by-side mp4. Benchmark artifacts, dev-server pages — anything the browser
loads.

## Usage

```bash
node scripts/canvas-orbit-video.mjs --out out.mp4 \
  --label "GLM 5.3 Flash=artifacts/glm/pagoda.html" \
  --label "GPT-6.1 Sol=https://127.0.0.1:4173/pagoda.html" \
  --seconds 9
```

- `--label NAME=SOURCE` — repeat per panel; SOURCE is an `.html` file path or an
  http(s) URL. 1–4 panels.
- `--seconds` — drag duration per panel (default 9; one drag of one viewport
  width is one full turn for OrbitControls).
- `--fps` (default 20), `--panel-width`/`--panel-height` (default 640×384),
  `--viewport-width`/`--viewport-height` (default 1000×600), `--settle-ms`
  (default 12000 — heavy voxel scenes build instanced meshes first),
  `--keep-frames`, `--browser /path` (default: newest
  `chromium_headless_shell-*` in the shared Playwright cache, or
  `OXAGENT_RENDER_CHECK_BROWSER`).
- Exit codes: 2 bad args · 3 no browser · 4 no ffmpeg · 5 capture failure.

## Why resampling by frame count

Pages repaint at wildly different rates under the GPU-less headless browser
(one real real run: 29 fps vs 5.9 vs 3.5). The three captures are resampled
to the SAME FRAME COUNT — not the same wall-clock rate — so panel *i* is the
same orbit angle everywhere and the panels stay in step. Each capture is one
full turn, so the cut loops cleanly.

## Requirements

Node ≥ 22 (built-in WebSocket, no npm dependencies) and `ffmpeg` on PATH.
