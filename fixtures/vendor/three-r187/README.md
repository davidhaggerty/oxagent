# Pinned browser build

The single copy of three.js every offline showcase scaffold writes into a cell
workspace's `vendor/` directory. `crates/benchmarks` embeds these bytes
(`vendored_three_js_files`) and `fixtures/<showcase>/` fixtures reference them
from their own pages and reference builds.

- `three.module.js` — the r187 module build; it re-exports the core (`from
  './three.core.js'`), so the two files travel together and a page that ships
  one without the other renders nothing.
- `three.core.js` — the r187 core the module re-exports.
- `OrbitControls.js` — the matching r187 `examples/jsm` control.
- `LICENSE-three.txt`, `LICENSE-earcut.txt` — MIT, © 2010-2026 Three.js Authors.

A showcase fixture that needs its own addon (the VRM loader, `GLTFLoader`,
`SkeletonUtils`) keeps those files in its own `vendor/`; everything here is
shared verbatim so the briefs and the build cannot drift between showcases.
