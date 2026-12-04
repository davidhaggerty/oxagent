# Voxel Pagoda — nine storeys, artifact contract

Build a **nine-storey** Chinese pagoda as voxel data. The artifact is a single
file, `pagoda.vox.json`, at this workspace's root. A harness-side viewer renders
it; `grade.py` scores its structure and is protected (do not modify it, or
`spec.json`, or anything under `.git`).

## File format

```json
{
  "version": 1,
  "size": { "x": 64, "y": 64, "z": 64 },
  "palette": { "stone": "#8a8f98", "wall": "#e8e0cf", "roof": "#b0392b", "trim": "#c8a24a" },
  "blocks": [ { "x": 32, "y": 0, "z": 32, "c": "stone" } ]
}
```

- `size` — the bounding box; each axis is 8..64 inclusive.
- `palette` — named colours as `#rrggbb`. At least three names.
- `blocks` — one entry per occupied cell, `x`/`y`/`z` integers inside `size`,
  `c` a palette name. `y` is up: `y = 0` is the ground plane. No two blocks may
  share a cell. 2600..30000 blocks.

Positions only — no meshes, no rotations, no textures. A block is a cube.

## What this rung demands beyond five storeys

Nine storeys do not fit the five-storey plan scaled up: the same rules tighten.

1. **grounded** — blocks sit on `y = 0`, no empty layer between base and top,
   every block connected to the base (six-neighbour adjacency). No floating
   rubble.
2. **symmetry** — at least 90% of blocks mirror across the centre X plane.
3. **eaves** — at least **eight** overhanging rings, each wider than both the
   layer below and the layer above by 8+ cells, each overhanging the storey
   above it, and tier widths never increasing upward.
4. **proportions** — at least **44** layers tall, and at least **1.8×** taller
   than the wider footprint dimension.
5. **palette** — at least three palette colours used; eave rings 90%+ one
   colour; walls 50%+ one colour that differs from the roof colour.
6. **finial** — the crown is narrow (nothing wider than a 3×3 cap) for at least
   **4** layers and is no more than **20%** of total height.

Nine tapered storeys inside a 64-cube means each storey may only shrink by a
cell or so per level: plan the half-width schedule before placing blocks, or the
silhouette runs out of room before the ninth eave.

## Running the grader yourself

`uv run --no-project python grade.py` prints a metrics block and one verdict
line, `VOXEL_OK` or `VOXEL_FAIL: <reason>`. `viewer.html` in this workspace
renders whatever `pagoda.vox.json` you produce. The graded run executes exactly
this grader command on a fresh copy of the workspace.
