# Clockwork Cascade

Clockwork Cascade tests procedural 3D coding with one shared brief: build a
self-running, inspectable Three.js marble machine. The model designs the
mechanisms and the art direction from scratch. There is no voxel constraint.
The [candidate brief](../prompts/clockwork-cascade.md) is embedded verbatim
(apart from trailing whitespace); the runner adds its standard task header
and tool allowlist.

| Setting | Value |
|---|---|
| Template / version | `clockwork-cascade` / 1 |
| Task | `clockwork-cascade:procedural_kinetic_sculpture` |
| Workspace fixture | [`fixtures/clockwork-cascade`](../fixtures/clockwork-cascade/README.md): Three.js r187 and matching OrbitControls, locally vendored |
| Deliverable | `clockwork-cascade.html` at the cell root, plus any needed relative HTML/JS/CSS files |
| Budget | 280 iterations; 5,400 seconds per task |
| Tools | `read`, `grep`, `glob`, `edit`, `write`, `todo`, `process_exec`, `render_check`, `view_image` |
| Command policy | `node`, `python`, and `python3` at workspace read/write; `ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `grep`, `find`, `diff` at read-only; no network |
| Browser check | `clockwork-cascade.html`; no external hosts; one fix-it nudge |
| Scoring | Human review only; no grader or verification command |

## Launch the first comparison

Use an `oxagent` binary built from a checkout containing this template. From
the CLI, with local or cloud provider profiles already configured:

```bash
oxagent benchmark authoring
oxagent benchmark create --template clockwork-cascade
oxagent benchmark run clockwork-cascade --in-process --samples 1 --cell-concurrency 1 \
  --agent LOCAL_PROFILE --agent CLOUD_PROFILE
```

Replace the example names with provider profile IDs. Using `--in-process`
ensures the new CLI, rather than a potentially older running gateway, owns
the run. The run command begins model inference and may incur provider charges.
Once the template has been created, it can also be opened in **Bench** on a
matching desktop/gateway build. Use the same version and fixture for all cells
and do not change the suite between targets. If the configured workspace does
not contain the fixture, the runner materializes the embedded copy in its run
area. An existing fixture directory is used as-is, so use an unmodified copy
or let the runner stage it. Keep provider settings, sample count, and concurrency
recorded with the run; one sample per model is not a ranking.

Before launch, make sure the **run host** has the Playwright Chromium headless
shell that OxAgent discovers, or a browser supplied through its existing
`OXAGENT_RENDER_CHECK_BROWSER` override. Both local and cloud models use the
same host tool surface. Screenshot attachment additionally requires profile
image support and inline images; the text render verdict does not. The task
keeps tools enabled on image turns.

## Review technical evidence and the sculpture

Open the scorecard and Flight Recorder for execution and tool telemetry. The
record-only browser check reports detected errors and blankness on an initial
frame. A missing browser is skipped and a browser that cannot finish is
inconclusive. A successful check does not prove that the entire machine loaded,
that the animation continues, or that every moving part aligns.

Open the captured artifact in Canvas, watch a full cycle and its loop seam,
test orbit and zoom, and reload. Look at the lift pickup and release, joins
between stages, marble clipping, and coordination of gears from several
angles. Review timing, stability, reproducibility, originality, geometric
detail, materials, lighting and overall composition before recording a human
verdict. Artifact capture retains the page, captured supporting files, and
fixture dependencies; keep their relative paths intact when replaying them.
The existing `film-benchmark-run` skill can select the configured HTML entry
for later exports; the benchmark itself does not record or export video.
