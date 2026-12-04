# Voxel Pagoda — artifact contract

Build a five-storey Chinese pagoda as **voxel data**. The artifact is a single
file, `pagoda.vox.json`, at this workspace's root. A harness-side viewer renders
it; `grade.py` scores its structure and is protected (do not modify it, or
`spec.json`, or anything under `.git`).

## File format

```json
{
  "version": 1,
  "size": { "x": 48, "y": 48, "z": 48 },
  "palette": { "stone": "#8a8f98", "wall": "#e8e0cf", "roof": "#b0392b", "trim": "#c8a24a" },
  "blocks": [ { "x": 24, "y": 0, "z": 24, "c": "stone" } ]
}
```

- `size` — the bounding box; each axis is 8..64 inclusive.
- `palette` — named colours as `#rrggbb`. At least three names.
- `blocks` — one entry per occupied cell, `x`/`y`/`z` integers inside `size`,
  `c` a palette name. `y` is up: `y = 0` is the ground plane. No two blocks may
  share a cell. 1200..20000 blocks.

Positions only — no meshes, no rotations, no textures. A block is a cube.

## What the grader checks

Six structural properties, each reported by name when it fails:

1. **grounded** — blocks sit on `y = 0`, no empty layer between base and top,
   and every block connects to the base (six-neighbour adjacency). No floating
   rubble.
2. **symmetry** — at least 90% of blocks have a mirror partner across the
   model's own centre X plane. A pagoda is bilaterally symmetric: build one half
   and mirror it, or place blocks symmetrically by construction.
3. **eaves** — at least four layers are *overhanging rings*: each is wider than
   both the layer below and the layer above by 8+ cells, and each overhangs the
   storey above it. Tier widths must not increase upward — the silhouette is a
   pyramid, never an hourglass or a box.
4. **proportions** — at least 24 layers tall, and at least 1.5× taller than the
   wider of the two footprint dimensions. Taller than it spreads.
5. **palette** — at least three palette colours actually used; the eave rings
   are 90%+ one colour (one building, one glaze); walls are 50%+ one colour
   that differs from the roof colour (figure/ground separation).
6. **finial** — above the top storey the crown is narrow (nothing wider than a
   3×3 cap) for at least 3 layers, and the crown is no more than 25% of total
   height. A spire, not a sixth storey.

## Shape of a passing build

A plausible plan, not a required one: a stepped stone terrace on the ground,
then per storey a hollow square wall shell (two cells thick) topped by an eave
ring that overhangs the wall by two cells on every side, each storey smaller
than the one below, corners in a trim colour, and a single-column gold finial on
a small cap. `viewer.html` in this workspace renders whatever
`pagoda.vox.json` you produce — open it to see your own result.

## Running the grader yourself

`uv run --no-project python grade.py` prints a metrics block and one verdict
line, `VOXEL_OK` or `VOXEL_FAIL: <reason>`. The graded run executes exactly this
command on a fresh copy of the workspace.
