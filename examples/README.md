# OxMark example benchmark definitions

Importable benchmark definitions (`oxagent benchmark create` / the desktop
import). Each is a complete, runnable suite — with one fixture caveat per
file, stated here.

## coding-bench-python.json

Five Python tasks whose `fixture_kind` is `workspace` and whose
`fixture_ref` is the built-in **`fixtures/python-coding-project`**
scaffold. That scaffold materializes automatically into the configured
workspace when the definition is stored, so this suite is born runnable:
every task gets the same stub (`src/main.py` raising
`NotImplementedError`), the task prompt carries the actual goal, and the
verification command (`uv run python -m src.main`) grades stdout against
the task's `expected_output`.

## coding-bench-rust.json
Three Rust tasks verified by `cargo run -q` whose `fixture_ref` values point
at the built-in **`fixtures/rust-coding-project`** scaffold (Cargo.toml + a
`todo!()` stub at `src/main.rs` + a `/target` ignore block). The scaffold
materializes automatically into the configured workspace when the
definition is stored, so this suite is born runnable: every task gets the
same stub, the task prompt carries the actual goal, and stdout is graded
against the task's `expected_output`.

## The jade-pagoda showcase ships as a template, not a file

The human-reviewed visual suite is built in:
`oxagent benchmark create --template jade-pagoda-garden` (also one click from
the benchmark lab's first-run picker). It is deliberately **not** mirrored here
as a JSON file — one brief, one place to edit: build a 16:9 orbitable voxel
pagoda garden as **one self-contained `pagoda.html`** (procedural geometry,
pinned three.js from a public CDN as its only runtime fetch, working
orbit/zoom/reset). `fixture_kind` is `inline` — there is nothing to seed — and
there are **no verification commands and no scoring rule beyond
`human_review`**: the cell runs to completion, the page is looked at, and an
operator records a 1–10 verdict. Nothing about that verdict is machine-graded,
so a blank or non-loading page is a delivery failure, judged by the person who
opened it.

Edit the brief on the created card rather than forking a file copy; retire its
runs first (a definition with run history is immutable). Compare results
side-by-side in the benchmark lab's artifact gallery, or cut one labeled mp4
across models with `scripts/canvas-orbit-video.mjs`.
