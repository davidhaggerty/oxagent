// The desktop haptic audit (F-DEL-30). The inventory records
// Survey — "lib/haptics.js has no desktop call site" — which
// none-bodies output disproved. This is the audit that replaces it:
//
//   1. Two production call sites exist, both HIG-toggle moments (the
//      terminal panel toggle) or the pairing sheet's open — the
//      alignment pattern the module's own header claims.
//   2. `hapticTick` is fire-and-forget BY CONTRACT: no mute consultation,
//      no animations check, and a rejected invoke is swallowed — a failed
//      tick may never break the click it confirms. The mute AND-gate
//      deliberately does not cover it (the contract silences three named
//      things and nothing else); expanding that is an operator decision,
//      parked in the ledger's OPERATOR INBOX rather than taken here.
//   3. Nothing else calls it — a third call site fails this test until
//      it is judged like the first two.

import { describe, it, expect } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import { join, relative, sep } from "node:path";

const SRC = join(import.meta.dirname, "..");
const haptics = () => readFileSync(join(SRC, "lib/haptics.js"), "utf8");

/// The judged moments: [file, handler].
const JUDGED = [
  ["actions/shell.js", "pair-phone"],
  ["actions/shell.js", "toggle-terminal"],
];

function handlerBody(file, name) {
  const text = readFileSync(join(SRC, file), "utf8");
  const re = new RegExp(`(?:async\\s+)?["']${name}["']\\s*\\(\\s*(?:\\{[^}]*\\})?\\s*\\)\\s*\\{`);
  const m = re.exec(text);
  if (!m) return null;
  let depth = 1, i = re.lastIndex;
  while (i < text.length && depth > 0) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}") depth--;
    i++;
  }
  return text.slice(m.lastIndex, i);
}

/// Every production call site of hapticTick outside its own module.
function callSites() {
  const sites = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name !== "test") walk(full);
        continue;
      }
      if (!entry.name.endsWith(".js") || entry.name.endsWith(".test.js")) continue;
      if (full.endsWith(join("lib", "haptics.js"))) continue;
      const text = readFileSync(full, "utf8");
      if (/\bhapticTick\s*\(/.test(text)) {
        sites.push(relative(SRC, full).split(sep).join("/"));
      }
    }
  };
  walk(SRC);
  return sites.sort();
}

describe("the desktop haptic call sites (F-DEL-30)", () => {
  it("every judged moment still ticks", () => {
    for (const [file, name] of JUDGED) {
      const body = handlerBody(file, name);
      expect(body, `${file}::${name}`).toBeTruthy();
      expect(body, `${file}::${name} lost its haptic tick`).toContain("hapticTick()");
    }
  });

  it("the audit covers every file that ticks — a fourth site fails until judged", () => {
    const judgedFiles = [...new Set(JUDGED.map(([f]) => f))].sort();
    expect(callSites()).toEqual(judgedFiles);
  });
});

describe("hapticTick's contract (fire-and-forget, never the click)", () => {
  it("swallows a rejected invoke — a failed tick cannot break the click", () => {
    expect(haptics()).toMatch(/invoke\("haptic_tick"\)\.catch\(\(\) => \{\}\)/);
  });

  it("consults neither mute nor animations — the gate question is the operator's", () => {
    // The mute contract silences three named things and nothing else;
    // expanding it is parked in the ledger's OPERATOR INBOX, not decided
    // by an unattended loop.
    const body = haptics();
    expect(body).not.toMatch(/oxagent\.mute|oxagent\.animations|applyMute/);
  });
});
