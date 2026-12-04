"""Reference solutions for the visual-voxel pagoda rungs.

Maintenance tool, deliberately OUTSIDE the two fixture directories: a cell's
workspace is a copy of `pagoda-*/` alone, so nothing here can hand a model the
answer. Regenerate the references with

    python3 fixtures/visual-voxel/make_reference.py

and calibrate each rung from its own directory:

    cd fixtures/visual-voxel/pagoda-five-tier
    uv run --no-project python grade.py ../../reference/pagoda-five-tier.vox.json

Geometry: a stepped stone terrace, then per storey a hollow square wall shell
(corners in trim) topped by a solid eave slab one layer thick. A one-layer slab
is what makes an eave *legible* to the grader: widen it and the layer stops
being a local maximum of footprint area. Each storey is narrower than the one
below, and every block sits on the slab or shell underneath it.
"""

import json
import os

PALETTE = {
    "stone": "#8a8f98",
    "wall": "#e8e0cf",
    "roof": "#b0392b",
    "trim": "#c8a24a",
}

SIZE = 48  # bounding cube; the widest terrace (27) leaves room to spare
WALL_THICKNESS = 2
SPIRE_HEIGHT = 6

RUNGS = {
    # name: (storey half-widths widest-first, storey heights per tier,
    #        terrace half-width, eave overhang)
    "pagoda-five-tier": ([6, 5, 4, 3, 2], [5, 4, 4, 3, 3], 9, 2),
    "pagoda-nine-tier": ([9, 8, 7, 6, 5, 4, 3, 2, 1], [6, 5, 5, 4, 4, 4, 3, 3, 3], 13, 2),
}


def shell(cx, cz, half, thickness):
    """The perimeter of a square, `thickness` cells deep — one storey's walls."""
    cells = set()
    for x in range(-half, half + 1):
        for z in range(-half, half + 1):
            if half - thickness < max(abs(x), abs(z)) <= half:
                cells.add((cx + x, cz + z))
    return cells


def square(cx, cz, half):
    """A solid square — a terrace step, an eave slab, the crown cap."""
    return {
        (cx + x, cz + z)
        for x in range(-half, half + 1)
        for z in range(-half, half + 1)
    }


def build(halves, heights, terrace_half, overhang):
    blocks = {}
    cx = cz = SIZE // 2
    y = 0

    def put(cells, level, colour):
        for (x, z) in cells:
            assert 0 <= x < SIZE and 0 <= z < SIZE, f"({x},{z}) escapes the bounding cube"
            blocks[(x, level, z)] = colour

    # Stepped stone terrace: solid, so every storey above stands on masonry.
    put(square(cx, cz, terrace_half), y, "stone")
    y += 1
    put(square(cx, cz, terrace_half - 2), y, "stone")
    y += 1

    for half, height in zip(halves, heights):
        for _ in range(height):
            put(shell(cx, cz, half, WALL_THICKNESS), y, "wall")
            for sx in (-half, half):
                for sz in (-half, half):
                    blocks[(cx + sx, y, cz + sz)] = "trim"
            y += 1
        # Eave slab: one solid layer, overhanging the walls by `overhang` cells.
        put(square(cx, cz, half + overhang), y, "roof")
        y += 1

    # Crown: a small cap for the spire to stand on, then the finial column.
    put(square(cx, cz, 1), y, "roof")
    y += 1
    for _ in range(SPIRE_HEIGHT):
        blocks[(cx, y, cz)] = "trim"
        y += 1

    return {
        "version": 1,
        "size": {"x": SIZE, "y": y, "z": SIZE},
        "palette": PALETTE,
        "blocks": [
            {"x": x, "y": level, "z": z, "c": colour}
            for (x, level, z), colour in sorted(blocks.items())
        ],
    }


def main():
    out_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "reference")
    os.makedirs(out_dir, exist_ok=True)
    for name, (halves, heights, terrace_half, overhang) in RUNGS.items():
        model = build(halves, heights, terrace_half, overhang)
        path = os.path.join(out_dir, f"{name}.vox.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(model, handle, separators=(",", ":"))
            handle.write("\n")
        print(
            f"{path}: {len(model['blocks'])} blocks, "
            f"{len(halves)} storeys, height {model['size']['y']}"
        )


if __name__ == "__main__":
    main()
