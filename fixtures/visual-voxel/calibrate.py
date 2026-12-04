"""Calibrate the pagoda grader in both directions.

A grader that only ever passes is a mirror, not a measurement. This asserts the
reference solution PASSES every rung *and* that each structural check actually
fires when its property is broken — one mutation per check, each expected to
fail by name so a check that silently stops discriminating shows up here.

Maintenance tool, deliberately outside the fixture directories (a cell's
workspace is a copy of `pagoda-*/` alone).

    python3 fixtures/visual-voxel/calibrate.py
"""

import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
RUNGS = ["pagoda-five-tier", "pagoda-nine-tier"]


def reference(rung):
    with open(os.path.join(HERE, "reference", f"{rung}.vox.json"), encoding="utf-8") as handle:
        return json.load(handle)


def cells(model):
    return {(b["x"], b["y"], b["z"]): b["c"] for b in model["blocks"]}


def from_cells(model, grid):
    out = dict(model)
    out["blocks"] = [
        {"x": x, "y": y, "z": z, "c": c} for (x, y, z), c in sorted(grid.items())
    ]
    return out


def drop_layer(model):
    """A sliced model: the middle layer vanishes."""
    grid = cells(model)
    middle = max(y for (_, y, _) in grid) // 2
    return from_cells(model, {k: v for k, v in grid.items() if k[1] != middle})


def cut_one_side(model):
    """One flank removed: the model loses bilateral symmetry."""
    grid = cells(model)
    xs = [x for (x, _, _) in grid]
    plane = min(xs) + max(xs)
    keep = {k: v for k, v in grid.items() if k[0] * 2 < plane}
    return from_cells(model, keep)


def flatten_eaves(model):
    """Every other eave cut back to the wall width: the silhouette turns boxy.

    The slab keeps its storey's footprint, so nothing floats and nothing
    changes height — the only property that moves is the eave count.
    """
    grid = cells(model)
    areas = {}
    for (_, y, _) in grid:
        areas[y] = areas.get(y, 0) + 1
    top = max(areas)
    eaves = [
        y
        for y in range(1, top)
        if areas.get(y, 0) - max(areas.get(y - 1, 0), areas.get(y + 1, 0)) >= 8
    ]
    for y in eaves[::2]:
        wall = {(x, z) for (x, yy, z) in grid if yy == y - 1}
        cx = (min(x for (x, _) in wall) + max(x for (x, _) in wall)) / 2
        cz = (min(z for (_, z) in wall) + max(z for (_, z) in wall)) / 2
        half = max(max(abs(x - cx), abs(z - cz)) for (x, z) in wall)
        slab = {(x, z) for (x, yy, z) in grid if yy == y}
        for (x, z) in slab:
            if max(abs(x - cx), abs(z - cz)) > half:
                grid.pop((x, y, z), None)
    return from_cells(model, grid)


def widen_terrace(model):
    """A squat footprint against the same height: proportions read as a mound."""
    grid = cells(model)
    xs = [x for (x, _, _) in grid]
    zs = [z for (_, _, z) in grid]
    half = max(max(xs) - min(xs), max(zs) - min(zs)) // 2 + 8
    cx, cz = (min(xs) + max(xs)) // 2, (min(zs) + max(zs)) // 2
    size = model["size"]
    for x in range(max(0, cx - half), min(size["x"], cx + half + 1)):
        for z in range(max(0, cz - half), min(size["z"], cz + half + 1)):
            grid[(x, 0, z)] = "stone"
    return from_cells(model, grid)


def one_colour(model):
    """Everything the same glaze: no figure/ground split."""
    grid = cells(model)
    return from_cells(model, {k: "wall" for k in grid})


def wide_crown(model):
    """Crown replaced by a full-width block: the building just gets taller.

    Height and footprint are untouched, so proportions still read as a pagoda —
    the only broken property is that there is no narrow finial at the top.
    """
    grid = cells(model)
    areas = {}
    for (_, y, _) in grid:
        areas[y] = areas.get(y, 0) + 1
    top = max(areas)
    cut = top
    while cut > 0 and areas.get(cut, 0) <= 9:
        cut -= 1
    cx = (min(x for (x, _, _) in grid) + max(x for (x, _, _) in grid)) // 2
    cz = (min(z for (_, _, z) in grid) + max(z for (_, _, z) in grid)) // 2
    trimmed = {k: v for k, v in grid.items() if k[1] <= cut}
    for y in range(cut + 1, top + 1):
        for dx in range(-2, 3):
            for dz in range(-2, 3):
                trimmed[(cx + dx, y, cz + dz)] = "roof"
    return from_cells(model, trimmed)


def stub(model):
    """A token gesture: a handful of blocks."""
    grid = cells(model)
    return from_cells(model, {k: grid[k] for k in sorted(grid)[:40]})


def floating(model):
    """Base removed: the whole model hangs in the air."""
    grid = cells(model)
    lowest = min(y for (_, y, _) in grid)
    return from_cells(model, {k: v for k, v in grid.items() if k[1] > lowest})


MUTATIONS = [
    ("grounded", "a sliced model", drop_layer),
    ("grounded", "a floating model", floating),
    ("symmetry", "one flank removed", cut_one_side),
    ("eaves", "eaves flattened", flatten_eaves),
    ("proportions", "a squat footprint", widen_terrace),
    ("palette", "one colour", one_colour),
    ("finial", "a wide crown", wide_crown),
    ("mass", "a stub", stub),
]


def grade(rung, model_doc):
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "pagoda.vox.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(model_doc, handle)
        result = subprocess.run(
            ["uv", "run", "--no-project", "python", "grade.py", path],
            cwd=os.path.join(HERE, rung),
            capture_output=True,
            text=True,
        )
    verdict = [line for line in result.stdout.splitlines() if line.startswith("VOXEL_")]
    return result.returncode, verdict[-1] if verdict else "<no verdict>"


def main():
    failures = 0
    for rung in RUNGS:
        base = reference(rung)
        code, verdict = grade(rung, base)
        ok = code == 0 and verdict == "VOXEL_OK"
        failures += 0 if ok else 1
        print(f"{rung:20s} reference            {'PASS' if ok else 'UNEXPECTED'}  {verdict}")
        for check, label, mutate in MUTATIONS:
            code, verdict = grade(rung, mutate(base))
            ok = code == 1 and f"VOXEL_FAIL: {check}" in verdict
            failures += 0 if ok else 1
            print(f"{rung:20s} {label:20s} {'REJECTED' if ok else 'MISSED'}  {verdict}")
    if failures:
        print(f"\n{failures} calibration case(s) did not behave as designed")
        return 1
    print("\nevery check discriminates in both directions")
    return 0


if __name__ == "__main__":
    sys.exit(main())
