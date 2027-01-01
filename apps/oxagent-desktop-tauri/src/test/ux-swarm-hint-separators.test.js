import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const STYLESHEET = resolve(HERE, "..", "styles.css");
const SWARM_RENDER = resolve(HERE, "..", "render", "swarm.js");
const css = readFileSync(STYLESHEET, "utf8");
const swarmSource = readFileSync(SWARM_RENDER, "utf8");

// DECK-18's lane: the ready hint from `.swarm-hint {` up to (not including)
// `.swarm-hint--warning {`. Selectors, not line numbers, anchor the slice.
const laneStart = css.indexOf("\n.swarm-hint {");
const laneEnd = css.indexOf("\n.swarm-hint--warning {");
if (laneStart < 0 || laneEnd < 0 || laneEnd <= laneStart) {
  throw new Error("swarm hint separator lane anchors moved");
}
const lane = css.slice(laneStart + 1, laneEnd);

function ruleFor(selector) {
  const at = lane.indexOf(`${selector} {`);
  if (at < 0) return "";
  const open = lane.indexOf("{", at);
  let depth = 0;
  for (let index = open; index < lane.length; index += 1) {
    if (lane[index] === "{") depth += 1;
    if (lane[index] === "}") {
      depth -= 1;
      if (depth === 0) return lane.slice(open + 1, index);
    }
  }
  return "";
}

describe("swarm ready-hint separators survive flex wrap", () => {
  it("renders no generated separator on a wrapping flex item", () => {
    // A `::after` dot on a flex child dangles at the end of a wrapped line and
    // leaves the following line unmarked, so wrapping is separated by gap only.
    expect(lane).not.toContain("::after");
    expect(lane).not.toContain("::before");
    expect(lane).not.toContain("content:");
  });

  it("keeps the row wrap and its token-only gap", () => {
    const ready = ruleFor(".swarm-hint--ready");
    expect(ready).toContain("display: flex");
    expect(ready).toContain("flex-wrap: wrap");
    expect(ready).toContain("gap: var(--space-2) var(--space-6)");
    expect(ready).not.toMatch(/\d+px/);
  });

  it("still separates the next-step cue by accent colour, not a delimiter", () => {
    const next = ruleFor(".swarm-hint--ready .swarm-hint-next");
    expect(next).toContain("color: var(--accent-bright)");
  });

  it("leaves the warning and danger hints outside the ready lane", () => {
    expect(css).toContain(".swarm-hint--warning {");
    expect(css).toContain(".swarm-hint--danger {");
  });

  it("marks the ready hint root with the wrapped row class in markup", () => {
    expect(swarmSource).toContain('class="swarm-hint swarm-hint--ready swarm-launch-bar"');
    expect(swarmSource).toContain('class="swarm-hint-next"');
  });
});
