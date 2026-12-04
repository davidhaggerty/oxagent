#!/usr/bin/env node
// Drill: syntax highlighting across every code surface — the operator's
// "code reads as uniform plain text" report against the shipped pipeline.
//
// The source pipeline is proven at string level (markdown.test.js asserts
// hljs spans in returned HTML; the Files probe tests assert tier attrs), but
// none of that proves the REAL engine kept the spans, that morphdom survived
// a repaint, or that the token classes resolve to visibly DISTINCT computed
// colors. This drill walks the same Swift + JavaScript fixtures through four
// surfaces in the real browser engine and reads getComputedStyle, so a plain
// text observation lands on one named boundary instead of a theory:
//
//   1. language plumbing    — data-hl-lang wrong/empty, or every surface 0
//   2. highlighting degrade — data-hl-tier escaped/per-line/splitter (a
//                             JavaScriptCore throw Chromium never sees)
//   3. DOM/morphdom loss    — spans present before a repaint, gone after
//   4. CSS invisibility     — spans present with equal computed colors — read
//                             per emitted CLASS (a probe-sample pass hides the
//                             classes the palette never colors at all)
//   5. installed drift      — everything green here while the operator's app
//                             still renders plain (app trails the repo)
//
// Walked: Files source (Swift + JS + HTML + XML + TOML + GraphQL + Proto + CSS,
// the data-hl-* probe), Review diff (Swift), live transcript fence (sampled
// mid-stream), an over-cap transcript fence across the live→persisted handoff
// (the tier-2 Stability leg), persisted transcript fence (both languages), a
// session-switch repaint, the light theme, and the tool-output ANSI palette
// (the fake provider's `ansi please` beat — live + persisted, both lanes)
// plus its truncation seam (`ansi wide please` — a cap-breaking payload read
// through the persisted head+tail splice, both lanes).
//
// Usage:
//   npm run drill:syntax-census
//   npm run drill:syntax-census -- --engine=webkit   # the engine parity lane
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.
//      OXMARK_CENSUS_TARGET=dist — boot the PRODUCTION bundle the gateway
//      embeds (compile-time `include_dir!`, so rebuild the gateway after
//      `npm run web:build`) instead of the vite harness. Same app, same
//      assertions, different bundle: the census boundary-5 reading.
// Screenshots land in ../../.oxagent/syntax-highlighting-evidence/<engine>[-dist]/.

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createSession, deleteSession, launchApp, probeGateway, gateway, CENSUS_TARGET } from "./lib.mjs";
import { drillEngine } from "./engine.mjs";

// The fixtures carry keyword, string, comment, number, type, and function
// tokens in both languages — enough for the distinct-color read without
// being so large the tiering degrades.
const SWIFT_BASELINE = `import Foundation

struct Greeter {
    let target: String

    // greet the operator by name
    func render() -> String {
        return "Hello, \\(target)!"
    }
}

let greeter = Greeter(target: "world")
print(greeter.render())
`;
const SWIFT_MODIFIED = `import Foundation

struct Greeter {
    let target: String
    let punctuation: String

    // greet the operator LOUDLY
    func render() -> String {
        return "HELLO, \\(target)\\(punctuation)"
    }
}

let greeter = Greeter(target: "world", punctuation: "!")
print(greeter.render())
`;
const JS_SOURCE = `export function greet(target) {
  // greet the operator by name
  const count = 42;
  return \`Hello, \${target}! (\${count})\`;
}
`;
// Markup, config and styles: the class families the Swift/JS fences above never
// emit (element names, attributes, CSS selector parts, config keys). They ride
// the same token block, so a class left unruled here renders as body text in
// exactly the way the operator's plain-text report describes.
const HTML_SOURCE = `<!doctype html>
<html lang="en">
  <!-- names, attributes and text each carry their own token -->
  <section id="a" class="card" data-count="42">operator</section>
</html>
`;
// The extension that exposed the plumbing break: `.xml` has to arrive as a
// language the registry ships, or it renders monochrome before any token color
// is reached.
const XML_SOURCE = `<?xml version="1.0" encoding="utf-8"?>
<!-- names, attributes and text each carry their own token -->
<greeting lang="en" count="42">
  <name>operator</name>
</greeting>
`;
// A `.toml` file: the table answers `toml`, which the frontend resolves into the
// ini family (highlight.js ships no toml grammar).
const TOML_SOURCE = `# the explorer's own config shape
[gateway]
port = 18803
bind = "127.0.0.1"

[memory]
retention_days = 30
`;
// The registry additions: an interface/schema file has to reach its
// grammar in the engine, not only in the unit suite.
const GRAPHQL_SOURCE = `# greet the operator by name
type Greeter {
  name: String!
  count: Int = 3
}

query Render($name: String!) {
  greeter(name: $name) { name }
}
`;
const PROTO_SOURCE = `syntax = "proto3";

message Greeter {
  string name = 1;
  repeated string tags = 3;
}
`;
const CSS_SOURCE = `/* a selector's parts carry ink, not just the declarations */
.card:hover,
#id > .link[data-x="1"]::before {
  color: #f8f8f2;
  margin: 0 auto;
}
`;

// A realistic-size Swift file (~1,600 lines / ~50 KB): the size class where
// the whole-file tier's engine behavior actually shows. The header comment in
// highlight-lines.js records JavaScriptCore throwing on whole-file subjects
// Chromium highlights fine — content/size-dependent, invisible at fixture
// scale. This file must stay on the whole tier with spans in EVERY engine.
function largeSwiftSource() {
  const header = `import Foundation

// Generated census fixture — a realistic-size application file.

protocol CacheNode {
    var identifier: String { get }
    func cost() -> Int
}

final class LRUCache {
    private(set) var capacity: Int
    private var storage: [String: Data] = [:]
    private let queue = DispatchQueue(label: "cache.lru")

    init(capacity: Int = 64) {
        self.capacity = capacity
    }

    func store(_ data: Data, forKey key: String) {
        // keep the operator's bytes warm
        queue.sync {
            storage[key] = data
            if storage.count > capacity {
                storage.removeValue(forKey: storage.keys.first ?? "")
            }
        }
    }
}
`;
  let body = "";
  for (let i = 0; i < 220; i += 1) {
    body += `
final class Section${i}: CacheNode {
    let identifier: String
    private var entries: [String: Int] = [:]

    init(identifier: String = "section-${i}") {
        self.identifier = identifier
    }

    func cost() -> Int {
        // sections weigh their own entries
        return entries.values.reduce(0, +) * ${i + 1}
    }

    func bind(_ key: String, to value: Int) -> Bool {
        guard entries[key] == nil else {
            return false
        }
        entries[key] = value
        return true
    }
}
`;
  }
  return header + body;
}
const SWIFT_LARGE = largeSwiftSource();

const ENGINE = drillEngine();
// drills/ → scripts/ → app/ → repo root — then the gitignored evidence dir.
// The parity lane (`OXMARK_CENSUS_TARGET=dist`: the production bundle the
// gateway embeds) writes beside the harness lane, never over it — the two
// readings of the SAME app are the boundary-5 comparison.
const EVIDENCE_DIR = join(
  fileURLToPath(new URL(".", import.meta.url)),
  "../../../../.oxagent/syntax-highlighting-evidence",
  CENSUS_TARGET === "dist" ? `${ENGINE}-dist` : ENGINE,
);

// The live-window checks sample the bubble MID-RUN, which needs the page to
// receive run events as they fire. The harness lane does; the gateway-served
// (dist) page's event delivery stalls today (RD-19: the row sits at "Waiting
// on the model" for the whole window while the run completes server-side and
// a later poll paints the reply), so those checks run on the regression lane
// only. The completion, handoff, and persisted checks below cover both lanes.
const LIVE_WINDOW_CHECKS = CENSUS_TARGET === "harness";
const shot = async (page, name) => {
  mkdirSync(EVIDENCE_DIR, { recursive: true });
  const path = join(EVIDENCE_DIR, `${name}.png`);
  await page.screenshot({ path, fullPage: true });
  return path;
};

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[syntax-census]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function seedWorkspace(root) {
  mkdirSync(root, { recursive: true });
  const git = (...args) => execFileSync("git", args, { cwd: root, stdio: "pipe" });
  git("init", "-q");
  writeFileSync(join(root, "Sample.swift"), SWIFT_BASELINE);
  writeFileSync(join(root, "Sample.js"), JS_SOURCE);
  writeFileSync(join(root, "Markup.html"), HTML_SOURCE);
  writeFileSync(join(root, "Markup.xml"), XML_SOURCE);
  writeFileSync(join(root, "Config.toml"), TOML_SOURCE);
  writeFileSync(join(root, "Schema.graphql"), GRAPHQL_SOURCE);
  writeFileSync(join(root, "Service.proto"), PROTO_SOURCE);
  writeFileSync(join(root, "Styles.css"), CSS_SOURCE);
  writeFileSync(join(root, "Large.swift"), SWIFT_LARGE);
  git("add", "-A");
  git("-c", "user.email=drill@example.com", "-c", "user.name=drill", "commit", "-qm", "baseline");
  writeFileSync(join(root, "Sample.swift"), SWIFT_MODIFIED);
}

// In-page census of one root: token span count, class histogram, and the
// computed colors of representative token classes plus the plain code color.
// page.evaluate serializes the callback, so the summarizer is inlined into
// each reader below (Node-scope helpers don't exist inside the page).
const distinctColors = (census) => {
  const seen = new Set();
  for (const value of Object.values(census.colors || {})) {
    if (value) seen.add(value);
  }
  return seen.size;
};
const describeColors = (census) => JSON.stringify(census.colors);

// Boundary 4, class-complete: every token class the grammar actually emitted
// must resolve to ink that differs from the block's plain text. The sampled
// keyword/string/comment probes below cannot see a class the palette simply
// never colors — those spans render at the base ink, which IS the operator's
// "code reads as uniform plain text" report, and a realistic file hides
// hundreds of them behind a passing five-color probe.
//
// One class is exempt by design (`styles.css`): the stock stylesheets leave
// `punctuation` uncolored — it is the surface's structure, not a token — so it
// is the single accepted same-ink class, named here rather than skipped
// silently.
const BASE_INK_BY_DESIGN = new Set(["hljs-punctuation"]);

const checkClassInk = (label, census) => {
  const plain = census?.colors?.plain;
  const sameInk = Object.entries(census?.classColors || {})
    .filter(([, ink]) => ink === plain)
    .map(([cls]) => cls)
    .filter((cls) => !BASE_INK_BY_DESIGN.has(cls));
  check(`${label}: every emitted token class reads distinct from plain ink`,
    Boolean(plain) && sameInk.length === 0,
    `plain=${plain} same-ink=[${sameInk.join(", ")}] classColors=${JSON.stringify(census?.classColors || {})}`);
};

// A class with no rule of its own inherits whatever wraps it, so a nested
// token can collapse into its parent's ink and still pass the plain-ink read
// above: the substitution slot (`${…}` / `\(…)`) lives INSIDE its literal, so
// unruled it renders in the string ink, i.e. as literal text. Pin the pair.
const checkClassInkPair = (label, census, a, b) => {
  const left = census?.classColors?.[a];
  const right = census?.classColors?.[b];
  check(`${label}: ${a} reads distinct from ${b}`,
    Boolean(left) && Boolean(right) && left !== right,
    `${a}=${left} ${b}=${right}`);
};

// The transcript's SECOND fixed palette: tool output's ANSI emulation
// (`src/lib/ansi.js` SGR_CLASSES). The hljs legs above never walk it — the
// fake provider's `ansi please` beat drives a real exec whose stdout carries
// SGR bytes for every family, and the census reads the live and persisted
// cells the way the operator sees them. Three reads per cell: every family
// arrives, family inks stay pairwise distinct (fg and bg scoped separately —
// attribute families own other properties), and the SGR pass is faithful
// (marker text survives, the CR-progress line collapses, no raw ESC).
const ANSI_NORMALS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
const ANSI_FAMILIES = [
  ...ANSI_NORMALS.map((name) => `ansi-fg-${name}`),
  ...ANSI_NORMALS.map((name) => `ansi-fg-bright-${name}`),
  ...ANSI_NORMALS.map((name) => `ansi-bg-${name}`),
  ...ANSI_NORMALS.map((name) => `ansi-bg-bright-${name}`),
  "ansi-bold", "ansi-dim", "ansi-italic", "ansi-underline", "ansi-invert",
];
const ansiCellCensus = (page) =>
  page.evaluate(() => {
    const cells = [...document.querySelectorAll(".tc-output.tc-ansi")];
    const cell = cells[cells.length - 1];
    if (!cell) return null;
    const read = (el) => {
      const cs = getComputedStyle(el);
      return { color: cs.color, bg: cs.backgroundColor, weight: cs.fontWeight, style: cs.fontStyle, deco: cs.textDecorationLine, opacity: cs.opacity };
    };
    const families = {};
    for (const el of cell.querySelectorAll("[class*='ansi-']")) {
      for (const cls of [...el.classList].filter((c) => c.startsWith("ansi-"))) {
        if (!families[cls]) families[cls] = { ...read(el), text: el.textContent };
      }
    }
    return { cells: cells.length, plain: read(cell).color, text: cell.textContent, families };
  });
const checkAnsiFamilies = (label, reading) => {
  const missing = ANSI_FAMILIES.filter((cls) => !reading?.families?.[cls]);
  check(`${label}: every SGR family the emulation maps arrives as a span`,
    Boolean(reading) && missing.length === 0,
    `missing=[${missing.join(", ")}] families=${Object.keys(reading?.families || {}).length}`);
};
const checkAnsiDistinct = (label, reading) => {
  const collisions = [];
  const seenFg = new Map();
  const seenBg = new Map();
  for (const cls of Object.keys(reading?.families || {}).sort()) {
    const ink = reading.families[cls];
    if (cls.startsWith("ansi-fg-")) {
      if (seenFg.has(ink.color)) collisions.push(`${cls}==${seenFg.get(ink.color)}(${ink.color})`);
      else seenFg.set(ink.color, cls);
    } else if (cls.startsWith("ansi-bg-")) {
      if (seenBg.has(ink.bg)) collisions.push(`${cls}==${seenBg.get(ink.bg)}(${ink.bg})`);
      else seenBg.set(ink.bg, cls);
    }
  }
  check(`${label}: SGR family inks stay pairwise distinct`,
    Boolean(reading) && collisions.length === 0, `collisions=[${collisions.join(", ")}]`);
};
const checkAnsiFidelity = (label, reading) => {
  const text = reading?.text || "";
  const bad = [];
  for (const marker of ["fg30", "fg97", "bg40", "bg107", "at1", "at7"]) {
    if (!text.includes(marker)) bad.push(`missing ${marker}`);
  }
  if (/100%/.test(text)) bad.push('CR line did not collapse ("100%" still present)');
  if (text.includes("\x1b")) bad.push("raw ESC byte in cell text");
  check(`${label}: SGR fidelity — markers survive, the CR line collapses, no raw ESC`,
    Boolean(reading) && bad.length === 0, bad.join("; "));
};

async function ensureExplorer(page) {
  await page.evaluate(() => {
    const toggle = document.querySelector('[data-action="toggle-sidebar-mode"][data-mode="explorer"]');
    if (toggle && toggle.getAttribute("aria-pressed") !== "true") toggle.click();
  });
}

async function openFile(page, fileName) {
  await ensureExplorer(page);
  await page.waitForSelector(`[data-action="select-explorer-file"][data-path="${fileName}"]`, { timeout: 15000 });
  await page.evaluate((name) => {
    document.querySelector(`[data-action="select-explorer-file"][data-path="${name}"]`)?.click();
  }, fileName);
  await page.waitForSelector("#inspectorPane table.file-lines", { timeout: 15000 });
  await page.waitForTimeout(400);
}

const filesCensus = (page) =>
  page.evaluate(() => {
    const table = document.querySelector("#inspectorPane table.file-lines");
    if (!table) return null;
    const summarize = (root) => {
      const spans = [...root.querySelectorAll("span")].filter((s) =>
        [...s.classList].some((c) => c.startsWith("hljs-")));
      const classes = {};
      for (const s of spans) {
        for (const c of s.classList) if (c.startsWith("hljs-")) classes[c] = (classes[c] || 0) + 1;
      }
      const colorOf = (sel) => {
        const el = root.querySelector(sel);
        return el ? getComputedStyle(el).color : null;
      };
      // Boundary 4 is a per-CLASS verdict, not a per-sample one: a token class
      // the palette never colors resolves to the base ink and reads as plain
      // text while a keyword/string/comment probe of the same block still looks
      // fine. Record the ink of the first element of EVERY emitted class.
      const classColors = {};
      for (const s of spans) {
        for (const c of s.classList) {
          if (c.startsWith("hljs-") && !classColors[c]) classColors[c] = getComputedStyle(s).color;
        }
      }
      const code = root.matches("code") ? root : root.querySelector("code");
      return {
        spanCount: spans.length,
        classes,
        classColors,
        colors: {
          keyword: colorOf(".hljs-keyword"),
          string: colorOf(".hljs-string"),
          comment: colorOf(".hljs-comment"),
          title: colorOf(".hljs-title, .hljs-function .hljs-title"),
          number: colorOf(".hljs-number, .hljs-literal"),
          plain: code ? getComputedStyle(code).color : null,
        },
      };
    };
    return {
      tier: table.getAttribute("data-hl-tier"),
      lang: table.getAttribute("data-hl-lang"),
      declared: Number(table.getAttribute("data-hl-spans") || 0),
      ...summarize(table),
    };
  });

const transcriptCensus = (page) =>
  page.evaluate(() => {
    const summarize = (root) => {
      const spans = [...root.querySelectorAll("span")].filter((s) =>
        [...s.classList].some((c) => c.startsWith("hljs-")));
      const classes = {};
      for (const s of spans) {
        for (const c of s.classList) if (c.startsWith("hljs-")) classes[c] = (classes[c] || 0) + 1;
      }
      const colorOf = (sel) => {
        const el = root.querySelector(sel);
        return el ? getComputedStyle(el).color : null;
      };
      // Per-class ink too — see filesCensus: boundary 4 is per-CLASS.
      const classColors = {};
      for (const s of spans) {
        for (const c of s.classList) {
          if (c.startsWith("hljs-") && !classColors[c]) classColors[c] = getComputedStyle(s).color;
        }
      }
      const code = root.matches("code") ? root : root.querySelector("code");
      // Tier-2 fingerprint: the order-sensitive class sequence, the boundary
      // marker count, and the FULL content length (the copy contract — the
      // text survives the cap even where the color stops).
      const capMarks = root.querySelectorAll(".code-cap-mark").length;
      const fingerprint = spans
        .map((s) => [...s.classList].filter((c) => c.startsWith("hljs-")).join(" "))
        .join("|");
      const contentChars = code ? code.textContent.length : 0;
      return {
        spanCount: spans.length,
        classes,
        classColors,
        capMarks,
        contentChars,
        fingerprint,
        colors: {
          keyword: colorOf(".hljs-keyword"),
          string: colorOf(".hljs-string"),
          comment: colorOf(".hljs-comment"),
          title: colorOf(".hljs-title, .hljs-function .hljs-title"),
          number: colorOf(".hljs-number, .hljs-literal"),
          plain: code ? getComputedStyle(code).color : null,
        },
      };
    };
    const out = {};
    for (const block of document.querySelectorAll(".code-block")) {
      const langLabel = block.querySelector(".code-lang")?.textContent?.trim() || "unknown";
      const code = block.querySelector("code");
      if (!code) continue;
      out[langLabel] = summarize(code);
    }
    return out;
  });

// The whole-pane Review diff census: this drill modifies exactly one file, so
// the pane's diff IS the Swift diff (asserted below).
const reviewCensus = (page) =>
  page.evaluate(() => {
    const pane = document.querySelector("#inspectorPane");
    if (!pane) return null;
    const summarize = (root) => {
      const spans = [...root.querySelectorAll("span")].filter((s) =>
        [...s.classList].some((c) => c.startsWith("hljs-")));
      const classes = {};
      for (const s of spans) {
        for (const c of s.classList) if (c.startsWith("hljs-")) classes[c] = (classes[c] || 0) + 1;
      }
      const colorOf = (sel) => {
        const el = root.querySelector(sel);
        return el ? getComputedStyle(el).color : null;
      };
      const code = root.matches("code") ? root : root.querySelector("code");
      return {
        spanCount: spans.length,
        classes,
        colors: {
          keyword: colorOf(".hljs-keyword"),
          string: colorOf(".hljs-string"),
          comment: colorOf(".hljs-comment"),
          title: colorOf(".hljs-title, .hljs-function .hljs-title"),
          number: colorOf(".hljs-number, .hljs-literal"),
          plain: code ? getComputedStyle(code).color : null,
        },
      };
    };
    const paths = [...pane.querySelectorAll(".diff-file-path")].map((n) => n.textContent.trim());
    return { paths, ...summarize(pane) };
  });

async function openReviewTab(page) {
  // Empty panel → the launcher grid has direct cards; a tab-open state (the
  // Files leg) → the launcher is the tab strip's "+" menu. Both end at review.
  const opened = await page.evaluate(() => {
    const gridCard = document.querySelector('.panel-launcher [data-action="open-panel-tab"][data-panel-type="review"]');
    if (gridCard) {
      gridCard.click();
      return true;
    }
    const plus = document.querySelector('[data-action="toggle-panel-launcher"]');
    if (plus) {
      plus.click();
      return false;
    }
    document.querySelector('[data-action="toggle-side-panel"]')?.click();
    return false;
  });
  if (!opened) {
    await page.waitForSelector('.overflow-menu [data-action="open-panel-tab"][data-panel-type="review"]', { timeout: 5000 });
    await page.evaluate(() => {
      document.querySelector('.overflow-menu [data-action="open-panel-tab"][data-panel-type="review"]')?.click();
    });
  }
  await page.waitForSelector(".diff-toolbar", { timeout: 15000 });
  // Opening Review while a file is open in the viewer scopes the diff to that
  // path (Sample.js here — no changes). Reset to the whole tree first.
  await page.evaluate(() => {
    document.querySelector('[data-action="review-diff-scope"][data-path=""]')?.click();
  });
  // The diff body loads by fetch after the tab mounts; a timeout here is a
  // diagnosis, not a wait failure — dump what the panel actually shows.
  try {
    await page.waitForSelector(".diff-file-path", { timeout: 20000 });
  } catch {
    const text = await page.evaluate(() => document.querySelector("#inspectorPane")?.innerText?.slice(0, 400) || "");
    throw new Error(`review diff never listed a file — panel shows: ${JSON.stringify(text)}`);
  }
  await page.waitForSelector(".diff-line", { timeout: 15000 });
  await page.waitForTimeout(800);
}

/// Wait for the gateway to report a pending approval for this session — the
/// positive control for the browser-mode finding: the screenshot the caller
/// takes after this returns is provably at "an approval exists" time, so a page
/// with no floater is not an artifact of looking too early.
async function waitForPendingApproval(sessionId, timeoutSeconds = 40) {
  for (let i = 0; i < timeoutSeconds * 2; i++) {
    const res = await gateway(`/api/v1/sessions/${sessionId}/approvals`);
    const payload = await res.json().catch(() => ({}));
    const pending = payload?.approvals?.[0];
    if (pending?.id) return pending.id;
    await sleep(500);
  }
  throw new Error(`no pending approval appeared within ${timeoutSeconds}s`);
}

/// Resolve an approval through REST — the parity lane's path, because the
/// gateway-served (browser-mode) page does not surface the floater today
/// (RD-18). The run then completes and the render legs below are exercised
/// identically in both lanes.
async function approveViaRest(sessionId, approvalId) {
  const resolved = await gateway(`/api/v1/sessions/${sessionId}/oxloop/approvals/${approvalId}`, {
    method: "POST",
    body: JSON.stringify({ approved: true, resolved_by: "syntax-census drill" }),
  });
  if (!resolved.ok) throw new Error(`approval resolve failed: HTTP ${resolved.status}`);
}

async function waitForRunIdle(sessionId, timeoutSeconds = 150) {
  for (let i = 0; i < 30; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
    if (runs?.active_run) break;
    await sleep(500);
  }
  for (let i = 0; i < timeoutSeconds; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
    if (!runs?.active_run) return;
    await sleep(1000);
  }
  throw new Error(`run still active after ${timeoutSeconds}s`);
}

/// The positive-control read for the live-path captures: the gateway's run
/// state, not a DOM side effect — the stream caret outlives neither the run
/// nor a poll gap, so a DOM-only "was this mid-stream" check races the finish.
async function runActive(sessionId) {
  const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
  return Boolean(runs?.active_run);
}

async function reselectSession(page, sid) {
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector("[data-action='select-session']", { timeout: 15000 });
  await page.evaluate((id) => {
    const rows = [...document.querySelectorAll("[data-action='select-session']")];
    (rows.find((b) => b.dataset.session === id) || rows[0])?.click();
  }, sid);
  await page.waitForTimeout(1200);
}

const main = async () => {
  await probeGateway();
  const sid = await createSession("syntax-census drill");
  log("session", sid, "engine", ENGINE);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  seedWorkspace(session.project_root);
  log("seeded", session.project_root);
  // A second session so the repaint leg can switch away and back — the
  // morphdom remount the token-survival check is about.
  const sid2 = await createSession("syntax-census repaint pivot");

  const { browser, page } = await launchApp(sid);
  const census = {};
  try {
    // ── 1. Files: Swift and JS source, with the probe attrs.
    await openFile(page, "Sample.swift");
    census.filesSwift = await filesCensus(page);
    check("Files Swift: language resolved", census.filesSwift?.lang === "swift",
      `lang=${census.filesSwift?.lang} tier=${census.filesSwift?.tier}`);
    check("Files Swift: on a coloring tier (whole/chunked)",
      ["whole", "chunked"].includes(census.filesSwift?.tier), `tier=${census.filesSwift?.tier}`);
    check("Files Swift: token spans rendered",
      census.filesSwift?.spanCount > 0 && census.filesSwift?.declared > 0,
      `dom=${census.filesSwift?.spanCount} declared=${census.filesSwift?.declared}`);
    check("Files Swift: tokens read as distinct colors",
      distinctColors(census.filesSwift) >= 3 &&
        census.filesSwift.colors.keyword !== census.filesSwift.colors.plain,
      describeColors(census.filesSwift));
    checkClassInk("Files Swift", census.filesSwift);
    checkClassInkPair("Files Swift", census.filesSwift, "hljs-subst", "hljs-string");
    check("Files Swift: probe agrees with the DOM", census.filesSwift.declared === census.filesSwift.spanCount,
      `declared=${census.filesSwift?.declared} dom=${census.filesSwift?.spanCount}`);
    check("Files Swift screenshot saved", await shot(page, "files-swift"), EVIDENCE_DIR);

    await openFile(page, "Sample.js");
    census.filesJs = await filesCensus(page);
    check("Files JS: language resolved", census.filesJs?.lang === "javascript",
      `lang=${census.filesJs?.lang} tier=${census.filesJs?.tier}`);
    check("Files JS: token spans rendered",
      census.filesJs?.spanCount > 0 && census.filesJs?.declared > 0,
      `dom=${census.filesJs?.spanCount} declared=${census.filesJs?.declared}`);
    check("Files JS: tokens read as distinct colors",
      distinctColors(census.filesJs) >= 3 && census.filesJs.colors.keyword !== census.filesJs.colors.plain,
      describeColors(census.filesJs));
    checkClassInk("Files JS", census.filesJs);
    checkClassInkPair("Files JS", census.filesJs, "hljs-subst", "hljs-string");

    // Markup + styles: the families the Swift/JS legs never reach (element
    // names, attributes, selector parts). Read them in the same engine, on the
    // same token block.
    await openFile(page, "Markup.html");
    census.filesHtml = await filesCensus(page);
    check("Files HTML: language resolved", census.filesHtml?.lang === "html",
      `lang=${census.filesHtml?.lang} tier=${census.filesHtml?.tier}`);
    check("Files HTML: token spans rendered", census.filesHtml?.spanCount > 0,
      `dom=${census.filesHtml?.spanCount} declared=${census.filesHtml?.declared}`);
    checkClassInk("Files HTML", census.filesHtml);
    checkClassInkPair("Files HTML", census.filesHtml, "hljs-name", "hljs-string");
    check("Files HTML screenshot saved", await shot(page, "files-html"), EVIDENCE_DIR);

    // The plumbing legs: these two files exist to prove the gateway's
    // extension table names a grammar the registry ships. `lang=text` here
    // means the file opens monochrome no matter what the token block colors.
    await openFile(page, "Markup.xml");
    census.filesXml = await filesCensus(page);
    check("Files XML: language resolved to a shipped grammar", census.filesXml?.lang === "xml",
      `lang=${census.filesXml?.lang} tier=${census.filesXml?.tier}`);
    check("Files XML: token spans rendered", census.filesXml?.spanCount > 0,
      `dom=${census.filesXml?.spanCount} declared=${census.filesXml?.declared}`);
    checkClassInk("Files XML", census.filesXml);
    check("Files XML screenshot saved", await shot(page, "files-xml"), EVIDENCE_DIR);

    await openFile(page, "Config.toml");
    census.filesToml = await filesCensus(page);
    check("Files TOML: language resolved through the alias map", census.filesToml?.lang === "toml",
      `lang=${census.filesToml?.lang} tier=${census.filesToml?.tier}`);
    check("Files TOML: token spans rendered", census.filesToml?.spanCount > 0,
      `dom=${census.filesToml?.spanCount} declared=${census.filesToml?.declared}`);
    checkClassInk("Files TOML", census.filesToml);
    check("Files TOML screenshot saved", await shot(page, "files-toml"), EVIDENCE_DIR);

    // The registry additions, read in the engine.
    await openFile(page, "Schema.graphql");
    census.filesGraphql = await filesCensus(page);
    check("Files GraphQL: language resolved to a shipped grammar", census.filesGraphql?.lang === "graphql",
      `lang=${census.filesGraphql?.lang} tier=${census.filesGraphql?.tier}`);
    check("Files GraphQL: token spans rendered", census.filesGraphql?.spanCount > 0,
      `dom=${census.filesGraphql?.spanCount} declared=${census.filesGraphql?.declared}`);
    checkClassInk("Files GraphQL", census.filesGraphql);
    check("Files GraphQL screenshot saved", await shot(page, "files-graphql"), EVIDENCE_DIR);

    await openFile(page, "Service.proto");
    census.filesProto = await filesCensus(page);
    check("Files Proto: language resolved to a shipped grammar", census.filesProto?.lang === "protobuf",
      `lang=${census.filesProto?.lang} tier=${census.filesProto?.tier}`);
    check("Files Proto: token spans rendered", census.filesProto?.spanCount > 0,
      `dom=${census.filesProto?.spanCount} declared=${census.filesProto?.declared}`);
    checkClassInk("Files Proto", census.filesProto);
    check("Files Proto screenshot saved", await shot(page, "files-proto"), EVIDENCE_DIR);

    await openFile(page, "Styles.css");
    census.filesCss = await filesCensus(page);
    check("Files CSS: language resolved", census.filesCss?.lang === "css",
      `lang=${census.filesCss?.lang} tier=${census.filesCss?.tier}`);
    check("Files CSS: token spans rendered", census.filesCss?.spanCount > 0,
      `dom=${census.filesCss?.spanCount} declared=${census.filesCss?.declared}`);
    checkClassInk("Files CSS", census.filesCss);
    checkClassInkPair("Files CSS", census.filesCss, "hljs-selector-class", "hljs-comment");
    // A selector's NAME vs its pseudo part: the two families split, read
    // in the engine the operator actually uses.
    checkClassInkPair("Files CSS", census.filesCss, "hljs-selector-class", "hljs-selector-pseudo");
    check("Files CSS screenshot saved", await shot(page, "files-css"), EVIDENCE_DIR);

    // Realistic file size: the whole-file tier must hold at this scale, with
    // spans in the DOM — a tier drop here is the engine-throw signature the
    // highlight-lines.js header warns about.
    await openFile(page, "Large.swift");
    census.filesLarge = await filesCensus(page);
    check("Files large Swift: stayed on the whole tier",
      census.filesLarge?.tier === "whole", `tier=${census.filesLarge?.tier}`);
    check("Files large Swift: token spans rendered",
      census.filesLarge?.spanCount > 0 && census.filesLarge?.declared > 0,
      `dom=${census.filesLarge?.spanCount} declared=${census.filesLarge?.declared}`);
    check("Files large Swift: probe agrees with the DOM",
      census.filesLarge.declared === census.filesLarge.spanCount,
      `declared=${census.filesLarge?.declared} dom=${census.filesLarge?.spanCount}`);
    checkClassInk("Files large Swift", census.filesLarge);
    check("Files large Swift screenshot saved", await shot(page, "files-swift-large"), EVIDENCE_DIR);

    // ── 2. Review: the Swift working-tree diff.
    await openReviewTab(page);
    await page.waitForSelector(".diff-line", { timeout: 15000 });
    census.reviewSwift = await reviewCensus(page);
    check("Review: exactly the Swift file is modified",
      census.reviewSwift?.paths.length === 1 && census.reviewSwift.paths[0].includes("Sample.swift"),
      JSON.stringify(census.reviewSwift?.paths));
    check("Review Swift: token spans rendered", census.reviewSwift?.spanCount > 0,
      `spans=${census.reviewSwift?.spanCount}`);
    check("Review Swift: tokens read as distinct colors",
      distinctColors(census.reviewSwift) >= 2 &&
        census.reviewSwift.colors.keyword !== census.reviewSwift.colors.plain,
      describeColors(census.reviewSwift));
    check("Review screenshot saved", await shot(page, "review-swift"), EVIDENCE_DIR);

    // ── 2b. The per-call diff: an approved swift write leaves persisted
    // file_diffs; clicking the tool row's diff chip opens the Review tab's
    // "this call" view (toolDiffBlock). The working-tree legs above never
    // exercise this path — it is the surface the operator's plain-text
    // screenshot showed.
    await page.locator('textarea[data-input="draft"]').fill("approval run swift patch");
    for (let i = 0; i < 80; i++) {
      const enabled = await page.evaluate(() => {
        const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
        return !!button && !button.disabled;
      });
      if (enabled) break;
      await sleep(250);
    }
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    if (CENSUS_TARGET === "dist") {
      // Positive control, then the evidence: wait until the GATEWAY reports the
      // approval, and only then capture the page — the harness lane proves the
      // floater renders when the page is the dev harness.
      const approvalId = await waitForPendingApproval(sid);
      check("Dist target: approval-pending screenshot saved", await shot(page, "approval-pending"), EVIDENCE_DIR);
      await approveViaRest(sid, approvalId);
    } else {
      await page.waitForSelector(".approval-floater", { timeout: 30000 });
      await page.evaluate(() => {
        [...document.querySelectorAll('[data-action="resolve-oxloop"]')]
          .find((b) => /approve/i.test(b.innerText))?.click();
      });
    }
    await waitForRunIdle(sid);
    await reselectSession(page, sid);
    await page.waitForSelector('[data-action="open-workspace-path"][data-path="Census.swift"]', { timeout: 20000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === "Census.swift" && b.dataset.callId)?.click();
    });
    await page.waitForSelector("#inspectorPane .tc-diff .diff-line", { timeout: 15000 });
    await page.waitForTimeout(600);
    census.callDiff = await page.evaluate(() => {
      const root = document.querySelector("#inspectorPane .tc-diff");
      if (!root) return null;
      const spans = [...root.querySelectorAll("span")].filter((s) =>
        [...s.classList].some((c) => c.startsWith("hljs-")));
      const colorOf = (sel) => {
        const el = root.querySelector(sel);
        return el ? getComputedStyle(el).color : null;
      };
      const code = root.querySelector("code");
      return {
        paths: [...root.querySelectorAll(".diff-file-path")].map((n) => n.textContent.trim()),
        spanCount: spans.length,
        colors: {
          keyword: colorOf(".hljs-keyword"),
          string: colorOf(".hljs-string"),
          number: colorOf(".hljs-number, .hljs-literal"),
          title: colorOf(".hljs-title, .hljs-function .hljs-title"),
          plain: code ? getComputedStyle(code).color : null,
        },
      };
    });
    check("Call diff: the call's own Swift diff renders",
      census.callDiff?.paths.some((p) => p.includes("Census.swift")) === true,
      JSON.stringify(census.callDiff?.paths));
    check("Call diff Swift: token spans rendered", (census.callDiff?.spanCount || 0) > 0,
      `spans=${census.callDiff?.spanCount}`);
    check("Call diff Swift: tokens read as distinct colors",
      distinctColors(census.callDiff || { colors: {} }) >= 3 &&
        census.callDiff?.colors?.keyword !== census.callDiff?.colors?.plain,
      describeColors(census.callDiff || { colors: {} }));
    check("Call diff Swift: number vs title tokens distinct",
      Boolean(census.callDiff?.colors?.number) &&
        census.callDiff.colors.number !== census.callDiff.colors.title,
      describeColors(census.callDiff || { colors: {} }));
    check("Call diff screenshot saved", await shot(page, "call-diff-swift"), EVIDENCE_DIR);

    // ── 3. Live transcript: send the syntax prompt, census the fence
    // MID-STREAM (the swift block closes while later tokens still stream).
    await page.locator('textarea[data-input="draft"]').fill("syntax please");
    for (let i = 0; i < 80; i++) {
      const enabled = await page.evaluate(() => {
        const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
        return !!button && !button.disabled;
      });
      if (enabled) break;
      await sleep(250);
    }
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    // A fence appears the instant its opening line lands — as an EMPTY block
    // (0 spans) until the first content token parses. Sample until the Swift
    // block has actually taken tokens, so the assertion reads the coloring
    // state, not the arrival instant. Giving up mid-stream (a fence that
    // never takes a span) is the failure signal. Regression lane only — the
    // gateway-served page's run-event delivery stalls (RD-19), so a mid-run
    // sample there reads the page, not the run.
    census.live = null;
    census.liveGrowth = null;
    let growthChecked = false;
    if (LIVE_WINDOW_CHECKS) {
      for (let i = 0; i < 100; i++) {
        const blocks = await transcriptCensus(page);
        if (blocks.swift) census.live = blocks;
        // The over-cap bash fence streams BEFORE the swift one — this loop is
        // the only watcher awake during its growth window, so the growth
        // capture (a real code block, highlighted, marker-free, run active)
        // happens here. One gateway read settles the run-active control.
        if (LIVE_WINDOW_CHECKS && !growthChecked) {
          const bash = blocks.bash;
          if (bash && bash.contentChars > 0 && bash.capMarks === 0 && bash.spanCount > 0) {
            growthChecked = true;
            if (await runActive(sid)) {
              census.liveGrowth = { contentChars: bash.contentChars, spanCount: bash.spanCount };
            }
          }
        }
        // Mature state: keyword/string/comment all painted. Until then the
        // fence is still mid-growth — keep sampling while the stream runs.
        if (blocks.swift && distinctColors(blocks.swift) >= 3) break;
        await sleep(200);
      }
    }
    const liveSwift = census.live?.swift;
    check("Live transcript: Swift fence rendered mid-stream", !LIVE_WINDOW_CHECKS || Boolean(liveSwift),
      LIVE_WINDOW_CHECKS ? JSON.stringify(Object.keys(census.live || {})) : "skipped (RD-19: no live event delivery on the gateway-served page)");
    check("Live transcript: Swift token spans present", !LIVE_WINDOW_CHECKS || (liveSwift?.spanCount || 0) > 0,
      LIVE_WINDOW_CHECKS ? `spans=${liveSwift?.spanCount}` : "skipped (RD-19)");
    check("Live transcript: Swift tokens read as distinct colors",
      !LIVE_WINDOW_CHECKS || distinctColors(liveSwift || { colors: {} }) >= 3,
      LIVE_WINDOW_CHECKS ? describeColors(liveSwift || { colors: {} }) : "skipped (RD-19)");

    // ── 3b. The over-cap fence (tier 2). Two true observables:
    // (a) GROWTH — while the run is active the fence grows inside the live
    //     row as a real code block (highlighted spans, no marker yet);
    // (b) COMPLETION — the completed fence carries exactly one boundary
    //     marker. A mid-stream CAPPED capture is unreachable by design: past
    //     the streaming tail's sync-parse cap the unparsed tail renders as
    //     escaped text (the streaming-freeze guard), so the capped render
    //     materializes only at the completion parse — which the handoff
    //     checks below pin byte-for-byte against the persisted render.
    census.liveBash = null;
    for (let i = 0; i < 160; i++) {
      const blocks = await transcriptCensus(page);
      const bash = blocks.bash;
      if (bash && bash.capMarks === 1 && bash.contentChars > 20000) {
        census.liveBash = blocks;
        break; // the capped render materializes once; nothing later differs
      }
      await sleep(250);
    }
    const liveGrowth = census.liveGrowth;
    const liveBash = census.liveBash?.bash;
    check("Capped fence live: grew highlighted inside the live row while the run was active",
      !LIVE_WINDOW_CHECKS || Boolean(liveGrowth),
      !LIVE_WINDOW_CHECKS
        ? "skipped (RD-19: no live event delivery on the gateway-served page)"
        : liveGrowth
          ? `chars=${liveGrowth.contentChars} spans=${liveGrowth.spanCount}`
          : "no mid-run growth observed");
    check("Capped fence live: exactly one tier boundary marker at completion",
      liveBash?.capMarks === 1, `capMarks=${liveBash?.capMarks}`);
    check("Capped fence live: prefix spans present at completion",
      (liveBash?.spanCount || 0) > 0, `spans=${liveBash?.spanCount}`);
    await waitForRunIdle(sid);
    check("Live transcript screenshot saved", await shot(page, "transcript-live"), EVIDENCE_DIR);

    // ── 3c. Live ANSI: the fake provider's `ansi please` beat drives a real
    // process_exec whose stdout carries SGR bytes for every family the ANSI
    // emulation maps. The exec floats an approval under the fixture's prompt
    // policy — resolve it through REST (the parity lane's path) so both lanes
    // drive identically; the cell read itself stays lane-gated like the live
    // fence legs above (RD-19: the gateway-served page paints on reselect).
    await page.locator('textarea[data-input="draft"]').fill("ansi please");
    for (let i = 0; i < 80; i++) {
      const enabled = await page.evaluate(() => {
        const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
        return !!button && !button.disabled;
      });
      if (enabled) break;
      await sleep(250);
    }
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    const ansiApprovalId = await waitForPendingApproval(sid);
    if (ansiApprovalId) await approveViaRest(sid, ansiApprovalId);
    await waitForRunIdle(sid);
    if (LIVE_WINDOW_CHECKS) {
      await page.evaluate(() => {
        const cells = [...document.querySelectorAll(".tc-output.tc-ansi")];
        const details = cells[cells.length - 1]?.closest("details");
        if (details && !details.open) details.open = true;
      });
      await page.locator(".tc-output.tc-ansi").last().scrollIntoViewIfNeeded();
      census.ansiLive = await ansiCellCensus(page);
      check("Live ANSI: the provider-driven cell renders",
        census.ansiLive?.cells >= 1, `cells=${census.ansiLive?.cells}`);
      checkAnsiFamilies("Live ANSI", census.ansiLive);
      checkAnsiDistinct("Live ANSI", census.ansiLive);
      checkAnsiFidelity("Live ANSI", census.ansiLive);
      check("Live ANSI screenshot saved", await shot(page, "transcript-ansi-live"), EVIDENCE_DIR);
    }

    // ── 4. Persisted transcript: reload → reselect → both fences.
    await reselectSession(page, sid);
    await page.waitForSelector(".code-block", { timeout: 15000 });
    await page.waitForTimeout(600);
    census.persisted = await transcriptCensus(page);
    for (const lang of ["swift", "javascript"]) {
      const block = census.persisted[lang];
      check(`Persisted transcript ${lang}: fence rendered with token spans`,
        (block?.spanCount || 0) > 0, `spans=${block?.spanCount} blocks=${JSON.stringify(Object.keys(census.persisted))}`);
      check(`Persisted transcript ${lang}: tokens read as distinct colors`,
        distinctColors(block || { colors: {} }) >= 3, describeColors(block || { colors: {} }));
      checkClassInk(`Persisted transcript ${lang}`, block);
      checkClassInkPair(`Persisted transcript ${lang}`, block, "hljs-subst", "hljs-string");
      // The JS fixture carries a numeric literal; the palette must give it a
      // Hue of its own, not the title/comment gray (the finding:
      // number and title BOTH resolved to --gold-bright).
      if (lang === "javascript" && block) {
        check("Persisted transcript javascript: number vs title tokens distinct",
          Boolean(block.colors.number) && block.colors.number !== block.colors.title,
          describeColors(block));
        check("Persisted transcript javascript: number vs comment tokens distinct",
          Boolean(block.colors.number) && block.colors.number !== block.colors.comment,
          describeColors(block));
        check("Persisted transcript javascript: five-way color separation",
          distinctColors(block) >= 5, describeColors(block));
      }
    }
    // ── 4b. Handoff stability (the S5 card): the capped fence must render
    // IDENTICALLY live and persisted — same span sequence, same content,
    // same boundary marker. This is the north-star Stability metric.
    const persistedBash = census.persisted.bash;
    check("Handoff capped bash: fence rendered with token spans",
      (persistedBash?.spanCount || 0) > 0, `spans=${persistedBash?.spanCount}`);
    check("Handoff capped bash: exactly one tier boundary marker",
      persistedBash?.capMarks === 1, `capMarks=${persistedBash?.capMarks}`);
    check("Handoff capped bash: content preserved past the cap",
      persistedBash?.contentChars > 20000 && persistedBash?.contentChars === liveBash?.contentChars,
      `persisted=${persistedBash?.contentChars} live=${liveBash?.contentChars}`);
    check("Handoff capped bash: token sequence identical live → persisted",
      Boolean(liveBash) && persistedBash?.fingerprint === liveBash?.fingerprint,
      `live spans=${liveBash?.spanCount} persisted spans=${persistedBash?.spanCount} `
        + `fingerprints ${liveBash?.fingerprint === persistedBash?.fingerprint ? "match" : "DIVERGE"}`);
    check("Handoff small fences: no tier marker below the cap",
      census.persisted.swift?.capMarks === 0 && census.persisted.javascript?.capMarks === 0,
      `swift=${census.persisted.swift?.capMarks} javascript=${census.persisted.javascript?.capMarks}`);
    checkClassInk("Handoff capped bash (persisted)", persistedBash);
    await page.evaluate(() => document.querySelector(".code-cap-mark")?.scrollIntoView({ block: "center" }));
    await page.waitForTimeout(300);
    check("Capped fence boundary screenshot saved", await shot(page, "transcript-cap-boundary"), EVIDENCE_DIR);
    check("Persisted transcript screenshot saved", await shot(page, "transcript-persisted-dark"), EVIDENCE_DIR);

    // ── 4c. Persisted ANSI: the same cell across the persisted render — the
    // live→persisted handoff the fence legs pin above, transposed to the ANSI
    // palette. Reads the view section 4 just reselected, so both lanes run it
    // (RD-19 stalls only live event delivery; the reloaded history carries
    // the cell on the gateway-served page too).
    census.ansiPersisted = await ansiCellCensus(page);
    check("Persisted ANSI: the provider-driven cell survives the persisted render",
      (census.ansiPersisted?.cells || 0) >= 1, `cells=${census.ansiPersisted?.cells}`);
    checkAnsiFamilies("Persisted ANSI", census.ansiPersisted);
    checkAnsiDistinct("Persisted ANSI", census.ansiPersisted);
    checkAnsiFidelity("Persisted ANSI", census.ansiPersisted);
    check("Persisted ANSI screenshot saved", await shot(page, "transcript-ansi-persisted"), EVIDENCE_DIR);

    // ── 4d. Truncation seam: the provider's `ansi wide please` beat emits a
    // ~116 KB SGR payload — past the loop's inline tool-result cap, so the
    // persisted row is the head+tail splice. The wide payload ENDS in a
    // deliberately unterminated CSI sequence, so the tail window always
    // closes mid-escape: the emulation's drop path runs on every read, and
    // no raw ESC byte may leak into the cell. Both inks that must survive
    // the splice are pinned to the payload's construction: `◆headshot` is
    // the first line (head window), `◆tailshot` opens a bg paint in the
    // tail window. The loop's marker text is a MODEL-wire contract — the
    // operator surface LIFTS it into a `.tc-spool-notice` (counts + a Load
    // full output button naming the spool), so the notice is what the
    // census asserts, not inline marker text.
    await page.locator('textarea[data-input="draft"]').fill("ansi wide please");
    for (let i = 0; i < 80; i++) {
      const enabled = await page.evaluate(() => {
        const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
        return !!button && !button.disabled;
      });
      if (enabled) break;
      await sleep(250);
    }
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    const ansiWideApprovalId = await waitForPendingApproval(sid);
    if (ansiWideApprovalId) await approveViaRest(sid, ansiWideApprovalId);
    await waitForRunIdle(sid);
    await reselectSession(page, sid);
    // Attached, not visible: post-reselect tool rows render collapsed, and
    // the census read (textContent + computed styles) needs attachment only.
    await page.waitForSelector(".tc-output.tc-ansi", { state: "attached", timeout: 15000 });
    await page.waitForTimeout(600);
    census.ansiWide = await ansiCellCensus(page);
    const wideReading = census.ansiWide;
    const wideText = wideReading?.text || "";
    check("Persisted ANSI wide: the truncated payload still renders as an ANSI cell",
      (wideReading?.cells || 0) >= 2, `cells=${wideReading?.cells}`);
    const wideNotice = await page.evaluate(() => {
      const cells = [...document.querySelectorAll(".tc-output.tc-ansi")];
      const row = cells[cells.length - 1]?.closest(".tool-call");
      const counts = row?.querySelector(".tc-spool-counts")?.textContent?.trim() || "";
      const load = row?.querySelector(".tc-spool-load");
      const numbers = counts.match(/^([\d,]+) of ([\d,]+) chars shown · ([\d,]+) omitted$/);
      const int = (value) => Number(String(value || "").replace(/,/g, ""));
      return {
        counts,
        parsed: numbers ? { shown: int(numbers[1]), total: int(numbers[2]), omitted: int(numbers[3]) } : null,
        spoolPath: load?.getAttribute("data-path") || null,
      };
    });
    check("Persisted ANSI wide: the truncation notice lifts the loop's marker",
      Boolean(wideNotice.parsed) && wideNotice.parsed.total >= 100000 &&
        wideNotice.parsed.shown < wideNotice.parsed.total && Boolean(wideNotice.spoolPath),
      `counts="${wideNotice.counts}" spool=${wideNotice.spoolPath}`);
    check("Persisted ANSI wide: head-region ink survives the cap",
      wideReading?.families?.["ansi-fg-red"]?.text === "◆headshot",
      `red=${JSON.stringify(wideReading?.families?.["ansi-fg-red"]?.text)}`);
    check("Persisted ANSI wide: tail-region ink survives the cap",
      wideReading?.families?.["ansi-bg-blue"]?.text === "◆tailshot" &&
        wideReading?.families?.["ansi-bg-blue"]?.bg !== "rgba(0, 0, 0, 0)",
      `blue=${JSON.stringify(wideReading?.families?.["ansi-bg-blue"]?.text)} bg=${wideReading?.families?.["ansi-bg-blue"]?.bg}`);
    check("Persisted ANSI wide: no raw ESC leaks at the cut",
      Boolean(wideReading) && !wideText.includes("\x1b"), `esc=${wideText.includes("\x1b")}`);

    // ── 4e. Spool load × ANSI: the notice's one-click recovery — Load full
    // output — has never been driven against an SGR payload. Clicking it
    // fetches the spool text (the FULL ~116 KB payload, display-cap-free)
    // and re-renders the same cell. The census reads the loaded cell: the
    // palette still arrives in full, the omitted middle is present, the
    // guaranteed-unterminated tail still leaks no raw ESC, and the notice
    // flips to "full output loaded".
    await page.evaluate(() => {
      const cells = [...document.querySelectorAll(".tc-output.tc-ansi")];
      const row = cells[cells.length - 1]?.closest(".tool-call");
      const details = row?.closest("details");
      if (details && !details.open) details.open = true;
      row?.querySelector('.tc-spool-load[data-action="load-spool-output"]')?.scrollIntoView({ block: "center" });
    });
    await page.locator('.tc-spool-load[data-action="load-spool-output"]').last().click();
    await page.waitForSelector(".tc-spool-loaded", { timeout: 15000 });
    census.ansiSpoolLoaded = await ansiCellCensus(page);
    const loadedReading = census.ansiSpoolLoaded;
    const loadedText = loadedReading?.text || "";
    check("Loaded spool ANSI: the full payload re-renders as the same ANSI cell",
      (loadedReading?.cells || 0) >= 2, `cells=${loadedReading?.cells}`);
    // The wide payload deliberately cycles only 8 fg inks + one bg paint —
    // the full 37-family palette belongs to the `ansi please` cell. The
    // load's invariant is that the PALETTE SET is unchanged: the loaded
    // render carries exactly the families the capped view carried, over a
    // larger text extent.
    check("Loaded spool ANSI: the palette set is unchanged by the load",
      Boolean(loadedReading) && Boolean(wideReading) &&
        JSON.stringify(Object.keys(loadedReading?.families || {}).sort()) ===
          JSON.stringify(Object.keys(wideReading?.families || {}).sort()),
      `loaded=${Object.keys(loadedReading?.families || {}).sort().join(",")} ` +
        `capped=${Object.keys(wideReading?.families || {}).sort().join(",")}`);
    check("Loaded spool ANSI: the omitted middle is present past the load",
      loadedText.includes("line-600") && loadedText.length > wideText.length,
      `middle=${loadedText.includes("line-600")} loaded=${loadedText.length} capped=${wideText.length}`);
    check("Loaded spool ANSI: no raw ESC leaks from the full payload's tail",
      !loadedText.includes("\x1b"), `esc=${loadedText.includes("\x1b")}`);
    check("Loaded spool ANSI: the notice flips to loaded",
      await page.evaluate(() => {
        const cells = [...document.querySelectorAll(".tc-output.tc-ansi")];
        const row = cells[cells.length - 1]?.closest(".tool-call");
        return row?.querySelector(".tc-spool-loaded")?.textContent === "full output loaded";
      }), "notice reads 'full output loaded'");

    // ── 5. Repaint survival: switch session away and back (a state-driven
    // remount of the transcript subtree through morphdom), re-read counts.
    await page.evaluate((id) => {
      const rows = [...document.querySelectorAll("[data-action='select-session']")];
      rows.find((b) => b.dataset.session === id)?.click();
    }, sid2);
    await page.waitForTimeout(1000);
    await page.evaluate((id) => {
      const rows = [...document.querySelectorAll("[data-action='select-session']")];
      rows.find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForSelector(".code-block", { timeout: 15000 });
    await page.waitForTimeout(600);
    census.repainted = await transcriptCensus(page);
    for (const lang of ["swift", "javascript"]) {
      const before = census.persisted[lang]?.spanCount || 0;
      const after = census.repainted[lang]?.spanCount || 0;
      check(`Repaint survival ${lang}: token spans survive a morphdom remount`,
        after > 0 && after === before, `before=${before} after=${after}`);
      checkClassInk(`Repaint survival ${lang}`, census.repainted[lang]);
      checkClassInkPair(`Repaint survival ${lang}`, census.repainted[lang], "hljs-subst", "hljs-string");
    }

    // ── 6. Light theme: the same persisted census under [data-theme=light].
    await page.evaluate(() => localStorage.setItem("oxagent.theme", "light"));
    await reselectSession(page, sid);
    await page.waitForSelector(".code-block", { timeout: 15000 });
    await page.waitForTimeout(600);
    census.light = await transcriptCensus(page);
    const lightSwift = census.light.swift;
    check("Light theme Swift: tokens stay distinct",
      distinctColors(lightSwift || { colors: {} }) >= 3 &&
        lightSwift?.colors.keyword !== lightSwift?.colors.plain,
      describeColors(lightSwift || { colors: {} }));
    checkClassInk("Light theme Swift", lightSwift);
    checkClassInkPair("Light theme Swift", lightSwift, "hljs-subst", "hljs-string");
    const lightJs = census.light.javascript;
    check("Light theme javascript: number vs title tokens distinct",
      Boolean(lightJs?.colors.number) && lightJs.colors.number !== lightJs.colors.title,
      describeColors(lightJs || { colors: {} }));
    check("Light theme javascript: five-way color separation",
      distinctColors(lightJs || { colors: {} }) >= 5, describeColors(lightJs || { colors: {} }));
    checkClassInk("Light theme javascript", lightJs);
    checkClassInkPair("Light theme javascript", lightJs, "hljs-subst", "hljs-string");
    check("Light theme screenshot saved", await shot(page, "transcript-persisted-light"), EVIDENCE_DIR);

    // Full census table — the evidence the ledger records.
    log("CENSUS", JSON.stringify(census, null, 2));
    writeFileSync(join(EVIDENCE_DIR, "census.json"), JSON.stringify(census, null, 2));
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
    await deleteSession(sid2).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("LIVE VALIDATION FAILED");
    process.exit(1);
  }
  console.log("LIVE VALIDATION PASSED");
};

main().catch((error) => {
  console.error("[syntax-census] FAILED:", error?.message || error);
  process.exit(1);
});
