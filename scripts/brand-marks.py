#!/usr/bin/env python3
"""Canonical OxAgent pixel marks — the source of truth for the brand art.

The 20x18 design recreates the friendly face from OxAgent's original mascot:
outward ox horns, matching bright eyes, a rounded muzzle, and a small smile.
Every surface — the desktop app's inline SVG and the repo asset PNGs — renders
the same crisp, truly transparent, authored pixel grid.

Usage:
  uv run --with pillow scripts/brand-marks.py --check   # verify generated files are current
  uv run --with pillow scripts/brand-marks.py           # rewrite generated files

Emits apps/oxagent-desktop-tauri/src/lib/mark.js (in-app SVG), the true-alpha
assets/logo{-dark,}.png, and assets/app-icon.png (1024px icon source). After
regenerating, refresh the bundled icon set from the same art:
  cd apps/oxagent-desktop-tauri && npx tauri icon ../../assets/app-icon.png -o src-tauri/icons
"""

import argparse
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
APP = ROOT / "apps/oxagent-desktop-tauri"

# Four-color warm and midnight colorways. Both keep the eyes identical and
# avoid neon cyan/pink so the expression, horns, and silhouette do the work.
PALETTE = {
    "#": "#19162b",  # midnight ink, outlines, and matching eyes
    "o": "#c86e37",  # sunset-copper body
    "a": "#f1a33c",  # amber brow and smile accent
    "*": "#ffe2a3",  # ivory horns, eye highlights, and muzzle
    "b": "#343148",  # midnight-violet body
    "d": "#6f6384",  # muted violet brow and smile accent
}

# ── Brown colorway (assets/logo.png; light theme) ──────────────────────────
BROWN = """
....................
#*#..............#*#
#**#............#**#
.#**#oooooooooo#**#.
....#oooaaaaooo#....
...#oooooooooooo#...
.#oo##oooooooo##oo#.
..#oo#oooooooo#oo#..
...#oooooooooooo#...
...#oo*#oooo*#oo#...
...#oo##oooo##oo#...
...#oooooooooooo#...
....#ooo****ooo#....
....#**********#....
....#**#****#**#....
....#***####***#....
.....#**#aa#**#.....
......########......
"""

# ── Dark colorway (assets/logo-dark.png; dark theme) ───────────────────────
DARK = """
....................
#*#..............#*#
#**#............#**#
.#**#bbbbbbbbbb#**#.
....#bbbddddbbb#....
...#bbbbbbbbbbbb#...
.#bb##bbbbbbbb##bb#.
..#bb#bbbbbbbb#bb#..
...#bbbbbbbbbbbb#...
...#bb*#bbbb*#bb#...
...#bb##bbbb##bb#...
...#bbbbbbbbbbbb#...
....#bbb****bbb#....
....#**********#....
....#**#****#**#....
....#***####***#....
.....#**#dd#**#.....
......########......
"""


def parse(block):
    rows = [r for r in block.strip("\n").split("\n")]
    width = max(len(r) for r in rows)
    return [r.ljust(width, ".") for r in rows], width, len(rows)


def svg_for(grid, w, h):
    """Tight inline SVG: one merged horizontal run per row per color."""
    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}">']
    for y, row in enumerate(grid):
        x = 0
        while x < w:
            c = row[x]
            if c == ".":
                x += 1
                continue
            run = x
            while run < w and row[run] == c:
                run += 1
            parts.append(
                f'<rect x="{x}" y="{y}" width="{run - x}" height="1" fill="{PALETTE[c]}"/>'
            )
            x = run
    parts.append("</svg>")
    return "".join(parts)


def png_for(grid, w, h, cell=64, pad=1):
    """Square, true-alpha asset render (one design pixel = `cell` px)."""
    size = (max(w, h) + pad * 2) * cell
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = out.load()
    ox = (size - w * cell) // 2
    oy = (size - h * cell) // 2
    for y, row in enumerate(grid):
        for x, c in enumerate(row):
            if c == ".":
                continue
            r, g, b = (int(PALETTE[c][i : i + 2], 16) for i in (1, 3, 5))
            for yy in range(cell):
                for xx in range(cell):
                    px[ox + x * cell + xx, oy + y * cell + yy] = (r, g, b, 255)
    return out


def preview(grid, w, h, path):
    """Composite at real app sizes on both themes for eyeball verification."""
    bgs = {"dark": (21, 21, 23), "light": (255, 255, 255)}
    sizes = [14, 18, 28, 30, 64, 128]
    tile = 160
    out = Image.new("RGB", (tile * len(sizes), tile * len(bgs)), (60, 60, 64))
    for bi, bg in enumerate(bgs.values()):
        for si, s in enumerate(sizes):
            tile_img = Image.new("RGB", (tile, tile), bg)
            scale = s / max(w, h)
            gw, gh = round(w * scale), round(h * scale)
            ox = (tile - gw) // 2
            oy = (tile - gh) // 2
            tpx = tile_img.load()
            for y, row in enumerate(grid):
                for x, c in enumerate(row):
                    if c == ".":
                        continue
                    r, g, b = (int(PALETTE[c][i : i + 2], 16) for i in (1, 3, 5))
                    x0, y0 = ox + round(x * scale), oy + round(y * scale)
                    x1, y1 = ox + round((x + 1) * scale), oy + round((y + 1) * scale)
                    for yy in range(max(y0, 0), min(y1, tile)):
                        for xx in range(max(x0, 0), min(x1, tile)):
                            tpx[xx, yy] = (r, g, b)
            out.paste(tile_img, (si * tile, bi * tile))
    out.save(path)


MARKS = {"brown": parse(BROWN), "dark": parse(DARK)}


def icon_source():
    """1024x1024 transparent app-icon source (the brown colorway, 800px wide).

    Feed this to `tauri icon` to regenerate the whole src-tauri/icons set —
    icns/ico/pngs included — so the Dock, Finder, and the DMG window all show
    the freeform transparent ox instead of a white tile:
      cd apps/oxagent-desktop-tauri
      npx tauri icon ../../assets/app-icon.png -o src-tauri/icons
    """
    grid, w, h = MARKS["brown"]
    art = png_for(grid, w, h, cell=40, pad=0)  # 800x720 centered art
    out = Image.new("RGBA", (1024, 1024), (0, 0, 0, 0))
    out.alpha_composite(art, ((1024 - art.width) // 2, (1024 - art.height) // 2))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()

    marks = MARKS
    pngs = {"brown": ASSETS / "logo.png", "dark": ASSETS / "logo-dark.png"}
    icon_path = ASSETS / "app-icon.png"

    js = ['// OxAgent brand marks — generated by scripts/brand-marks.py. Do not hand-edit.',
          '// Two authored pixel colorways based on the original friendly mascot. The',
          '// "brown" colorway reads on dark surfaces (the app\'s default theme); the',
          '// "dark" ink colorway reads on light surfaces (its near-black body would',
          '// vanish on the app\'s dark background). Truly transparent, crisp at any',
          '// size — never import the tiled app-icon PNGs for in-app surfaces.',
          'const PALETTE = ' + "{ " + ", ".join(f'"{k}": "{v}"' for k, v in PALETTE.items()) + " };",
          ""]
    for name, (grid, w, h) in marks.items():
        key = name.upper()
        js.append(f'const {key}_GRID = [')
        for row in grid:
            js.append(f'  "{row}",')
        js.append('];')
        js.append("")
    js += [
        'function svg(grid) {',
        '  const w = grid[0].length;',
        '  const h = grid.length;',
        '  const rects = [];',
        '  for (let y = 0; y < h; y++) {',
        '    let x = 0;',
        '    while (x < w) {',
        '      const c = grid[y][x];',
        '      if (c === ".") { x++; continue; }',
        '      let run = x;',
        '      while (run < w && grid[y][run] === c) run++;',
        f'      rects.push(`<rect x="${{x}}" y="${{y}}" width="${{run - x}}" height="1" fill="${{PALETTE[c]}}"/>`);',
        '      x = run;',
        '    }',
        '  }',
        '  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" aria-hidden="true" focusable="false">${rects.join("")}</svg>`;',
        '}',
        '',
        '/** The OxAgent mark as an inline pixel-art SVG. variant: "dark" | "brown". */',
        'export function brandMark(variant = "dark") {',
        '  const grid = variant === "brown" ? BROWN_GRID : DARK_GRID;',
        '  return svg(grid);',
        '}',
        '',
    ]
    js_text = "\n".join(js)

    if args.check:
        target = APP / "src/lib/mark.js"
        if target.read_text() != js_text:
            raise SystemExit(f"{target} is stale — run scripts/brand-marks.py")
        for name, path in pngs.items():
            grid, w, h = marks[name]
            on_disk = Image.open(path).convert("RGBA").tobytes()
            if on_disk != png_for(grid, w, h).tobytes():
                raise SystemExit(f"{path} is stale — run scripts/brand-marks.py")
        if Image.open(icon_path).convert("RGBA").tobytes() != icon_source().tobytes():
            raise SystemExit(f"{icon_path} is stale — run scripts/brand-marks.py")
        print("generated files are current")
        return

    (APP / "src/lib/mark.js").write_text(js_text)
    for name, path in pngs.items():
        grid, w, h = marks[name]
        png_for(grid, w, h).save(path)
        preview(grid, w, h, f"/tmp/mark-{name}-preview.png")
    icon_source().save(icon_path)
    print("wrote mark.js + asset PNGs + app-icon source; previews in /tmp/mark-{brown,dark}-preview.png")


if __name__ == "__main__":
    main()
