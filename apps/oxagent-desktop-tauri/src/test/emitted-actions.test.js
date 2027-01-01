// Emitted-action liveness (audit — the reverse census of
// delegated-actions.test.js). That pin guarantees every registered handler has
// a production emission source; this one guarantees the opposite direction:
// every static `data-action="…"` / `data-form="…"` literal emitted by
// production markup has at least one registered consumer. An emitted name with
// no consumer is a dead button — it renders, it is clickable, and clicking
// does nothing, silently, in every runtime. No other test catches that shape:
// the handler-side pin only fires when a handler exists, and a missing handler
// produces no error anywhere (the delegators are `clicks[action]?.()` and
// `if (!handler) return` — deliberate no-ops by design).
//
// Consumer evidence comes in four shapes, each discovered by tracing the
// delegators in actions.js:
//   1. a `clicks` / `submits` key in a domain module (imported live, so bare
//      method-shorthand keys like `provider({ form, data })` count too),
//   2. a `dataset.action === "name"` branch — change-event controls (`<select>`
//      dials fire change, not click) are wired there, not in the clicks maps,
//   3. a programmatic dispatch — `clicks["name"]?.(...)` from keyboard
//      shortcuts and synthetic activation paths,
//   4. a special-case selector (resize handles, overflow-menu triggers,
//      terminal resize) consumed outside the maps.
// Dynamically constructed names stay in the explicit allowlist, mirroring the
// handler-side pin (the two allowlists deliberately overlap but are not
// identical — this pin needs nothing the other doesn't prove live).

import { describe, it, expect } from "vitest";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { basename, join, relative, sep } from "node:path";

const srcRoot = join(import.meta.dirname, "..");
const relPath = (path) => relative(srcRoot, path).split(sep).join("/");
const isLibDir = (dir) => basename(dir) === "lib";

// The same domain modules actions.js composes its registry from (actions.js
// import block). Kept literal — adding a domain module to actions.js without
// adding it here fails the pin only when that module emits nothing consumed;
// a new module's handlers are covered by the handler-side pin either way.
const DOMAIN_MODULES = [
  "shell",
  "sessions",
  "benchmark-runs",
  "benchmark-authoring",
  "pier-targets",
  "providers",
  "skills",
  "mcp",
  "swarm",
  "router",
  "project",
  "canvas",
  "compare",
  "command-center",
  "float-windows",
  "composer",
];

// Action names emitted via template interpolation (never a static literal), or
// consumed only through programmatic construction — proven live by the
// handler-side pin's DYNAMIC_ACTIONS notes. This pin's allowlist mirrors it.
const DYNAMIC_ACTIONS = new Set([
  "toggle-explorer-dir",
  "select-explorer-file",
  "pivot-group-by",
  "pivot-metric",
  "pivot-chart-type",
  "cancel-oxloop",
  "toggle-question-option",
]);

// Consumers outside the domain-module maps, each traced to its handler site:
// actions.js:329 terminal resize handle; panel-resize.js split handles;
// actions/_internal.js overflow-menu trigger selector (keyboard focus
// restoration — the open/close themselves are clicks-map actions).
const SPECIAL_CONSUMERS = new Set([
  "terminal-resize",
  "sidebar-resize",
  "inspector-resize",
  "toggle-menu",
  "toggle-card-menu",
]);

// Production corpus: every non-test JS file under src except vendored lib.
function corpusFiles() {
  const files = [];
  const walk = (dir) => {
    if (isLibDir(dir)) return; // vendored
    for (const entry of readdirSync(dir)) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) walk(full);
      else if (entry.endsWith(".js") && !entry.endsWith(".test.js") && !entry.endsWith(".bench.js"))
        files.push(full);
    }
  };
  walk(srcRoot);
  return files;
}

// Line-comment strip with the `://` protocol guard: a quoted
// sample of markup in prose would otherwise read as an emission.
function stripComments(src) {
  return src.replace(/(?<!:)\/\/[^\n]*/g, "");
}

// Every static data-action / data-form literal emitted anywhere in production
// source, with its file for the failure message.
function emittedNames(files) {
  const emitted = new Map(); // name -> [rel]
  for (const path of files) {
    const src = stripComments(readFileSync(path, "utf8"));
    const rel = relPath(path);
    for (const m of src.matchAll(/data-(?:action|form)="([a-z][a-z0-9-]+)"/g)) {
      (emitted.get(m[1]) ?? emitted.set(m[1], []).get(m[1])).push(rel);
    }
  }
  return emitted;
}

async function consumerNames(files) {
  const consumers = new Set(SPECIAL_CONSUMERS);
  for (const domain of DOMAIN_MODULES) {
    const { clicks, submits } = await import(`../actions/${domain}.js`);
    for (const name of Object.keys(clicks || {})) consumers.add(name);
    for (const name of Object.keys(submits || {})) consumers.add(name);
  }
  // Programmatic dispatch + change-branch wiring in actions.js:
  //   clicks["center-tab"]?.(…) (keyboard shortcuts)
  //   event.target.dataset.action === "select-agent"   (change dials)
  const actionsJs = stripComments(readFileSync(join(srcRoot, "actions.js"), "utf8"));
  for (const m of actionsJs.matchAll(/\b(?:clicks|submits)\["([a-z][a-z0-9-]+)"\]/g)) consumers.add(m[1]);
  for (const m of actionsJs.matchAll(/dataset\.action\s*(?:===|!==)\s*"([a-z][a-z0-9-]+)"/g)) consumers.add(m[1]);
  // The submit delegator special-cases one form by name before the map lookup
  // (form.dataset.form === "confirm" pops the stashed callback).
  for (const m of actionsJs.matchAll(/dataset\.form\s*===\s*"([a-z][a-z0-9-]+)"/g)) consumers.add(m[1]);
  // panel-resize.js consumes the split handles via closest() selectors.
  const panelResize = stripComments(readFileSync(join(srcRoot, "panel-resize.js"), "utf8"));
  for (const m of panelResize.matchAll(/data-action='([a-z][a-z0-9-]+)'/g)) consumers.add(m[1]);
  return consumers;
}

describe("emitted actions — every emitted data-action/data-form literal has a consumer", () => {
  it("resolves every static emission to a registered consumer or the dynamic allowlist", async () => {
    const files = corpusFiles();
    const emitted = emittedNames(files);
    expect(emitted.size).toBeGreaterThan(200); // census sanity: the surface stayed non-trivial
    const consumers = await consumerNames(files);
    const dead = [...emitted.entries()]
      .filter(([name]) => !consumers.has(name) && !DYNAMIC_ACTIONS.has(name))
      .map(([name, rels]) => `${name}  (emitted by ${rels.join(", ")})`);
    expect(dead, `emitted actions with no registered consumer (dead buttons): ${dead.join("; ")}`).toEqual([]);
  });
});

// The same pairing census generalized to every data-* attribute.
// An attribute emitted by production markup (or written via `dataset.x = …`)
// but never consumed — no dataset read, no getAttribute, no `[data-x…]`
// selector in JS or CSS, no attr() reference — is dead weight: it sits on
// every rendered node implying a contract nothing honors, and it survives
// Every refactor for free. Removed the three stragglers the census
// caught (data-message-role, data-task-index, data-category in the benchmark
// task editor). Consumption deliberately includes test files: a production
// emission consumed only by tests is a sanctioned test hook, not a dead
// attribute. Boolean data attributes (`data-menu-item`, no `=`) are out of
// scope — they can't be matched by the value-emission regex, and treating a
// bare `data-x` mention as its own consumer would make every boolean attr
// self-consuming.
describe("data-attribute pairing census", () => {
  const kebab = (s) => s.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

  it("every emitted data-* attribute is consumed somewhere", () => {
    const files = corpusFiles();
    const emitted = new Map(); // name -> [rel]
    for (const path of files) {
      const src = stripComments(readFileSync(path, "utf8"));
      const rel = relPath(path);
      for (const m of src.matchAll(/data-([a-z][a-z0-9-]+)\s*=/g)) {
        (emitted.get(m[1]) ?? emitted.set(m[1], new Set()).get(m[1])).add(rel);
      }
      for (const m of src.matchAll(/dataset\.([a-zA-Z][a-zA-Z0-9]*)\s*=/g)) {
        const name = kebab(m[1]);
        (emitted.get(name) ?? emitted.set(name, new Set()).get(name)).add(rel);
      }
    }
    // Consumption corpus: production JS + CSS + tests (test hooks count).
    const consumption = [];
    for (const path of files) consumption.push(stripComments(readFileSync(path, "utf8")));
    const cssPath = join(srcRoot, "styles.css");
    consumption.push(readFileSync(cssPath, "utf8").replace(/\/\*[\s\S]*?\*\//g, ""));
    const testDir = join(srcRoot, "test");
    for (const entry of readdirSync(testDir)) {
      if (entry.endsWith(".js")) consumption.push(readFileSync(join(testDir, entry), "utf8"));
    }
    const consumeCorpus = consumption.join("\n");
    const dead = [];
    for (const [name, rels] of [...emitted.entries()].sort()) {
      const camel = name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      // Consumption shape 1 — a dataset read (optional chaining included),
      // where a read is any access that is not a pure assignment (`= ` writes;
      // `===`/`!==` comparisons are reads — the lookahead demands a non-`=`
      // after the `=`, so `===` passes and `= "x"` blocks).
      const datasetRead = new RegExp(
        `dataset\\??\\.${camel}(?![a-zA-Z0-9_$])(?!\\s*=[^=])`,
      ).test(consumeCorpus);
      // Consumption shape 2 — the attribute named in a selector or API:
      // `[data-x…]` (JS querySelector / CSS rules), `attr(data-x…)` CSS
      // content, `getAttribute("data-x")`-family calls. All are preceded by
      // a bracket/paren/quote; a value emission in a template is preceded by
      // whitespace, which the lookbehind excludes.
      const mentioned = new RegExp(
        `(?<=[\\["'\`(])data-${name}(?![a-z0-9-])`,
      ).test(consumeCorpus);
      if (!mentioned && !datasetRead) dead.push(`${name}  (emitted by ${[...rels].join(", ")})`);
    }
    expect(dead, `data-* attributes emitted but never consumed: ${dead.join("; ")}`).toEqual([]);
  });
});
