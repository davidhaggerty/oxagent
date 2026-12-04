// The minimized-float audit (F-DEL-14). Proved the defect class
// once: `floatWindowChrome` skips `body()` when minimized
// (`minimized ? "" : body()`), so a float folded to a capsule has no panel —
// which is why the goal settle had no surface while the arpeggio played.
//
// This pins the audit result rather than leaving it a ledger line: in
// production, `minimize: true` appears exactly ONCE, on the Progress HUD. The
// command center, subagent activity, swarm and chat-subagent floats all pass
// `minimize` defaulting to false, so their bodies are always built and
// nothing can hide behind a capsule. The other `minimize: true` hits in the
// codebase are the float-window tests exercising that branch.
//
// The count assertion is deliberately strict. A second production site means
// another float can fold without its body — the exact shape that hid the
// settle — and that must be a deliberate, audited decision rather than
// something a future edit does by default.
import { describe, it, expect } from "vitest";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const RENDER = join(import.meta.dirname, "..", "render");

function walk(dir, out = []) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      if (!entry.endsWith(".test.js")) walk(full, out);
    } else if (full.endsWith(".js") && !full.endsWith(".test.js")) {
      out.push(full);
    }
  }
  return out;
}

describe("minimized floats", () => {
  it("exactly one production float can fold — the class has one instance", () => {
    const sites = [];
    for (const file of walk(RENDER)) {
      const src = readFileSync(file, "utf8");
      const re = /minimize:\s*true/g;
      let m;
      while ((m = re.exec(src))) {
        // The file, not the line: a line number goes stale on every edit to
        // that file, and the assertion that matters is *which* float folds,
        // not where in it.
        sites.push(file.slice(RENDER.length + 1));
      }
    }
    expect(sites, "a second folding float needs an audit").toEqual(["progress-window.js"]);
  });

  it("the fixed instance passes a settled flag — the settled-row pattern", () => {
    const src = readFileSync(join(RENDER, "progress-window.js"), "utf8");
    expect(src).toContain("settled: goalJustSettled(sessionId)");
  });

  it("the chrome honours the flag only on the folded branch", () => {
    const src = readFileSync(join(RENDER, "float-window.js"), "utf8");
    // The expanded window keeps the panel's own settle; the capsule is the
    // branch that needs the flag, because the expanded body does not render
    // while folded.
    const minimizedBranch = src.slice(src.indexOf("if (minimized) {"), src.indexOf("const dismissButton"));
    expect(minimizedBranch).toContain("float-window-capsule");
    expect(minimizedBranch).toContain("is-settled");
    // The expanded branch is covered by the tests above rather than a regex:
    // its body slot renders `bodyHtml` and the panel carries its own settle.
    expect(src).toContain('class="float-window-body">${bodyHtml}');
  });

  it("so a non-folding float renders its body at every size", () => {
    const src = readFileSync(join(RENDER, "float-window.js"), "utf8");
    // The gating line itself: without `minimize: true`, `minimized` is false
    // and body() runs regardless of window state.
    expect(src).toContain('(minimized ? "" : body())');
  });
});