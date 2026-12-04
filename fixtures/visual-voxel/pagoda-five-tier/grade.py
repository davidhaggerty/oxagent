"""Harness-side structural grader for the voxel-pagoda benchmark.

A *visual* build task is still gradable deterministically when the model's
deliverable is voxel DATA and the harness owns the renderer: every check below
reads `pagoda.vox.json` only — no screenshot, no vision judge, no model in the
loop — so a verdict repeats exactly and a failure names the structure that is
missing.

Thresholds come from `spec.json` beside this file (the task's difficulty rung),
never from constants here, so one grader serves every rung.

Reads:  pagoda.vox.json, spec.json
Prints: a metrics block, then exactly one verdict line.
        VOXEL_OK            (exit 0)
        VOXEL_FAIL: <why>   (exit 1)
"""

import json
import sys
from collections import deque

MODEL = "pagoda.vox.json"
SPEC = "spec.json"


class Fail(Exception):
    """A check failed; the message names the structural property."""


def load_spec():
    with open(SPEC, encoding="utf-8") as handle:
        return json.load(handle)


def load_model(path):
    try:
        with open(path, encoding="utf-8") as handle:
            return json.load(handle)
    except FileNotFoundError:
        raise Fail(f"missing: {path} was never written — no artifact, no pass")
    except (OSError, UnicodeDecodeError) as error:
        raise Fail(f"schema: {path} is unreadable ({error})")
    except json.JSONDecodeError as error:
        raise Fail(f"schema: {path} is not valid JSON ({error})")


def parse(doc, spec):
    if not isinstance(doc, dict):
        raise Fail("schema: the top level must be an object")
    if doc.get("version") != 1:
        raise Fail("schema: version must be 1")
    size = doc.get("size")
    if not isinstance(size, dict):
        raise Fail("schema: size must be an object with x, y, z")
    dims = {}
    low, high = spec["axis_range"]
    for axis in ("x", "y", "z"):
        value = size.get(axis)
        if not isinstance(value, int) or isinstance(value, bool):
            raise Fail(f"schema: size.{axis} must be an integer")
        if not low <= value <= high:
            raise Fail(f"schema: size.{axis}={value} is outside {low}..{high}")
        dims[axis] = value

    palette = doc.get("palette")
    if not isinstance(palette, dict) or len(palette) < 3:
        raise Fail("schema: palette must map at least 3 colour names to #rrggbb strings")
    for name, hexcode in palette.items():
        if not isinstance(name, str) or not name:
            raise Fail("schema: palette keys must be non-empty strings")
        if not isinstance(hexcode, str) or len(hexcode) != 7 or hexcode[0] != "#":
            raise Fail(f"schema: palette[{name!r}] must be a #rrggbb string")
        try:
            int(hexcode[1:], 16)
        except ValueError:
            raise Fail(f"schema: palette[{name!r}] is not hexadecimal")

    raw = doc.get("blocks")
    if not isinstance(raw, list):
        raise Fail("schema: blocks must be an array")
    if len(raw) < spec["min_blocks"]:
        raise Fail(
            f"mass: {len(raw)} blocks is under the {spec['min_blocks']} floor — "
            "this rung cannot be met by a stub"
        )
    if len(raw) > spec["max_blocks"]:
        raise Fail(f"mass: {len(raw)} blocks exceeds the {spec['max_blocks']} ceiling")

    blocks = {}
    for index, block in enumerate(raw):
        if not isinstance(block, dict):
            raise Fail(f"schema: blocks[{index}] must be an object")
        point = []
        for axis in ("x", "y", "z"):
            value = block.get(axis)
            if not isinstance(value, int) or isinstance(value, bool):
                raise Fail(f"schema: blocks[{index}].{axis} must be an integer")
            if not 0 <= value < dims[axis]:
                raise Fail(
                    f"schema: blocks[{index}].{axis}={value} is outside 0..{dims[axis] - 1}"
                )
            point.append(value)
        colour = block.get("c")
        if colour not in palette:
            raise Fail(f"schema: blocks[{index}].c={colour!r} is not a palette name")
        key = tuple(point)
        if key in blocks:
            raise Fail(f"schema: duplicate block at {key} — a voxel is one cell")
        blocks[key] = colour
    return dims, palette, blocks


def layer_areas(blocks):
    areas = {}
    for (_, y, _) in blocks:
        areas[y] = areas.get(y, 0) + 1
    return areas


def check_grounded(blocks, areas):
    if 0 not in areas:
        raise Fail("grounded: nothing on y=0 — the model floats")
    top = max(areas)
    empty = [y for y in range(top + 1) if y not in areas]
    if empty:
        raise Fail(f"grounded: layer y={empty[0]} is empty — the model is sliced")
    seen = {(x, 0, z) for (x, y, z) in blocks if y == 0}
    queue = deque(seen)
    while queue:
        x, y, z = queue.popleft()
        for step in ((1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)):
            neighbour = (x + step[0], y + step[1], z + step[2])
            if neighbour in blocks and neighbour not in seen:
                seen.add(neighbour)
                queue.append(neighbour)
    floating = len(blocks) - len(seen)
    if floating:
        raise Fail(f"grounded: {floating} block(s) float free of the base — rubble, not a building")
    return len(blocks)


def check_symmetry(blocks, spec):
    xs = [x for (x, _, _) in blocks]
    plane = min(xs) + max(xs)
    matched = sum(1 for (x, y, z) in blocks if (plane - x, y, z) in blocks)
    ratio = matched / len(blocks)
    floor = spec["symmetry_floor"]
    if ratio < floor:
        raise Fail(
            f"symmetry: {ratio:.0%} of blocks mirror across the centre X plane "
            f"(floor {floor:.0%}) — a pagoda is bilaterally symmetric"
        )
    return ratio


def check_eaves(areas, spec):
    top = max(areas)
    eaves = []
    for y in range(1, top):
        here = areas.get(y, 0)
        if here - max(areas.get(y - 1, 0), areas.get(y + 1, 0)) >= spec["eave_margin"]:
            eaves.append(y)
    if len(eaves) < spec["min_eaves"]:
        raise Fail(
            f"eaves: {len(eaves)} overhanging eave layer(s) found "
            f"(need {spec['min_eaves']}) — the silhouette is a box, not a pagoda"
        )
    widths = [areas[y] for y in eaves]
    for lower, upper in zip(widths, widths[1:]):
        if upper > lower:
            raise Fail(
                f"eaves: the tiers widen upward ({lower} cells below a {upper} above) — "
                "the silhouette is not a pyramid"
            )
    for y in eaves:
        if areas[y] - areas.get(y + 1, 0) < spec["eave_margin"]:
            raise Fail(f"eaves: layer y={y} is wide but does not overhang the storey above it")
    return eaves, widths


def check_proportions(blocks, areas, spec):
    height = max(areas) + 1
    if height < spec["min_height"]:
        raise Fail(
            f"proportions: {height} layers tall is under the {spec['min_height']} "
            "floor for this rung"
        )
    xs = [x for (x, _, _) in blocks]
    zs = [z for (_, _, z) in blocks]
    footprint = max(max(xs) - min(xs) + 1, max(zs) - min(zs) + 1)
    aspect = height / footprint
    if aspect < spec["min_aspect"]:
        raise Fail(
            f"proportions: {aspect:.2f}:1 is squat (floor {spec['min_aspect']}:1) — "
            "a pagoda stands taller than it spreads"
        )
    return height, footprint, aspect


def check_palette(blocks, eaves, spec):
    used = sorted({colour for colour in blocks.values()})
    if len(used) < spec["min_palette_used"]:
        raise Fail(
            f"palette: {len(used)} colour(s) used, {spec['min_palette_used']} required — "
            "the model is not using the palette it declared"
        )
    roof = {}
    for cell, colour in blocks.items():
        if cell[1] in eaves:
            roof[colour] = roof.get(colour, 0) + 1
    if not roof:
        raise Fail("palette: no eave blocks to colour")
    roof_top, roof_count = max(roof.items(), key=lambda item: item[1])
    uniformity = roof_count / sum(roof.values())
    if uniformity < spec["roof_uniformity"]:
        raise Fail(
            f"palette: eave rings are {uniformity:.0%} {roof_top!r} "
            f"(floor {spec['roof_uniformity']:.0%}) — one building has one glaze"
        )
    body = {}
    for cell, colour in blocks.items():
        if cell[1] not in eaves:
            body[colour] = body.get(colour, 0) + 1
    if not body:
        raise Fail("palette: nothing outside the eave layers — there are no walls")
    body_top, body_count = max(body.items(), key=lambda item: item[1])
    share = body_count / sum(body.values())
    if share < spec["body_dominant"]:
        raise Fail(
            f"palette: walls are only {share:.0%} one colour "
            f"(floor {spec['body_dominant']:.0%}) — visual noise, not architecture"
        )
    if body_top == roof_top:
        raise Fail(f"palette: roofs and walls are both {roof_top!r} — no figure/ground split")
    return used, roof_top, uniformity, body_top, share


def check_finial(areas, spec):
    top = max(areas)
    count = 0
    for y in range(top, 0, -1):
        if areas.get(y, 0) > 9:
            break
        count += 1
    if count < spec["min_finial"]:
        raise Fail(
            f"finial: {count} crown layer(s) above the top storey "
            f"(need {spec['min_finial']}) — the building stops instead of finishing"
        )
    share = count / (top + 1)
    if share > spec["max_finial_share"]:
        raise Fail(
            f"finial: the crown is {share:.0%} of total height "
            f"(ceiling {spec['max_finial_share']:.0%}) — a spire, not a storey"
        )
    widest = max(areas[y] for y in range(top - count + 1, top + 1))
    return count, widest


def main(argv):
    spec = load_spec()
    path = argv[1] if len(argv) > 1 else MODEL
    metrics = {}
    try:
        doc = load_model(path)
        dims, _palette, blocks = parse(doc, spec)
        areas = layer_areas(blocks)
        # Ordered so a structural miss is reported once, by the check that
        # owns it, rather than cascading through dependent checks.
        metrics["blocks"] = check_grounded(blocks, areas)
        metrics["symmetry"] = round(check_symmetry(blocks, spec), 3)
        eaves, widths = check_eaves(areas, spec)
        metrics["eaves"] = len(eaves)
        metrics["eave_widths"] = widths
        height, footprint, aspect = check_proportions(blocks, areas, spec)
        metrics["height"] = height
        metrics["footprint"] = footprint
        metrics["aspect"] = round(aspect, 2)
        used, roof_top, uniformity, body_top, body_share = check_palette(blocks, eaves, spec)
        metrics["colours"] = used
        metrics["roof"] = roof_top
        metrics["roof_uniformity"] = round(uniformity, 3)
        metrics["walls"] = body_top
        metrics["walls_share"] = round(body_share, 3)
        spire, spire_width = check_finial(areas, spec)
        metrics["finial_layers"] = spire
        metrics["finial_width"] = spire_width
    except Fail as failure:
        print(json.dumps(metrics, indent=2, sort_keys=True))
        print(f"VOXEL_FAIL: {failure}")
        return 1
    except (KeyError, TypeError) as error:
        print(f"VOXEL_FAIL: spec: {SPEC} is missing or malformed ({error})")
        return 1
    print(json.dumps(metrics, indent=2, sort_keys=True))
    print("PASS every structural check")
    print("VOXEL_OK")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
