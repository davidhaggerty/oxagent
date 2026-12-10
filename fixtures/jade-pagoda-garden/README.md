# Jade Pagoda Garden — vendored libraries

`vendor/` carries the pinned Three.js build the task's prompt directs agents to
import, so a cell never needs the network and the harness's render check
(hermetic: all DNS blackholed) can load the page exactly as a reviewer would.

- `three.module.js` — Three.js r187 (MIT, © 2010-2026 Three.js Authors), the
  pinned version the task brief names.
- `three.core.js` — the build's core module; `three.module.js` re-exports it,
  so both files stay in `vendor/` (MIT, © 2010-2026 Three.js Authors).
- `OrbitControls.js` — the matching r187 `examples/jsm` control, imported via
  the `three/addons/controls/OrbitControls.js` import-map key.
- `LICENSE-three.txt` — Three.js and OrbitControls (MIT).
- `LICENSE-earcut.txt` — the Earcut v2.2.4 port in Three.js (ISC).

## How a cell gets it

The `jade-pagoda-garden` template is a **workspace fixture**: creating it
materializes this directory into the configured agent workspace (the
`jade-pagoda-garden` scaffold ships these same files, embedded from here), and
every cell runs against a worktree or copy of it. A cell's workspace **is** this
directory, so the files sit at its root: the import path is `./vendor/…`, never
`./fixtures/jade-pagoda-garden/…` (the prefixed path exists only in the
configured workspace, where the scaffold is materialized as a source). A page
that imports the prefixed path paints nothing. The brief therefore imports
files, never a CDN:

```html
<script type="importmap">
{ "imports": {
    "three": "./vendor/three.module.js",
    "three/addons/controls/OrbitControls.js": "./vendor/OrbitControls.js"
} }
</script>
```

Nothing in that path touches the network — verified: a page importing the
vendored copy renders under `file://` with `--allow-file-access-from-files`
(zero console errors, `THREE.REVISION === '187'`), which is exactly how the
hermetic render check loads it. Artifact capture carries these files into the
artifact store beside `pagoda.html` (marked `fixture: true`), and the Canvas
document route serves them under the page's own ticket scope, so the artifact
previews as it renders.

Do not upgrade these files casually: the render check and the prompt both pin
this version, and a mismatch between the vendored build and the brief's
version number is a silent scoring hazard.
