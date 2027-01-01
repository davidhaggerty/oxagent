// DECK-13 — the recently-ended row's narrow-width guard.
//
// On the desktop board an ended card is ONE row: the headline beside a
// shrinkable side carrying the kind, status pill, recency meta, and the re-run
// verbs. The verbs are `flex: none`, so without a narrow guard the side spends
// the headline's width first and the last thing the operator reads is a stub.
// At the <=640px sheet the row stacks instead. This pin keeps that stack, its
// token row gap, and its reachable verbs together — and keeps the wrap OUT of
// the 1120px two-row density contract.
//
// Scope: the `.cc-ended-*` family only. Anchors are comment markers, never
// line numbers; the exact-string pins in mobile-viewport.test.js stay intact.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const stylePath = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const css = readFileSync(stylePath, "utf8");

const ENDED_START = "Narrow-proofing:";
const PHONE_START = "Command Center on a phone";
const PHONE_END = "Reduced Motion";

function slice(from, to) {
  const start = css.indexOf(from);
  const end = css.indexOf(to, start);
  expect(start).toBeGreaterThanOrEqual(0);
  expect(end).toBeGreaterThan(start);
  return css.slice(start, end);
}

const desktopEnded = () => slice(ENDED_START, PHONE_START);
const phone = () => slice(PHONE_START, PHONE_END);

function rule(block, selector) {
  const at = block.indexOf(selector);
  expect(at, `missing rule ${selector}`).toBeGreaterThanOrEqual(0);
  const open = block.indexOf("{", at);
  const close = block.indexOf("}", open);
  expect(close).toBeGreaterThan(open);
  return block.slice(at, close + 1);
}

describe("the ended row's narrow-width guard", () => {
  it("stacks the side under the headline at the phone threshold", () => {
    const sheet = phone();
    expect(sheet).toContain("@media (max-width: 640px) {");
    expect(sheet).toContain(".cc-ended-card { flex-wrap: wrap; align-items: flex-start; }");
    expect(sheet).toContain(".cc-ended-main { flex: 1 1 100%; }");
    const side = rule(sheet, ".cc-ended-side {");
    expect(side).toContain("flex: 1 1 100%");
    expect(side).toContain("flex-wrap: wrap");
  });

  it("spends a spacing token on the wrapped side's row gap", () => {
    const side = rule(phone(), ".cc-ended-side {");
    expect(side).toContain("row-gap: var(--space-4)");
    expect(side).not.toMatch(/row-gap:\s*\d+px/);
  });

  it("keeps the restart and compact verbs reachable when the side wraps", () => {
    const verbs = rule(desktopEnded(), ".cc-ended-side .cc-ended-restart,");
    expect(verbs).toContain("flex: none");
    expect(verbs).toContain("display: inline-flex");
    const sheet = phone();
    expect(sheet).toContain(".cc-ended-side .cc-ended-restart,");
    expect(sheet).toContain(".cc-card-controls button { padding: var(--space-5) var(--space-6); }");
    expect(rule(sheet, ".cc-ended-side {")).not.toContain("display: none");
  });

  it("does not carry the wrap into the 1120px two-row density contract", () => {
    const card = rule(desktopEnded(), ".cc-ended-card {");
    expect(card).toContain("display: flex; align-items: center;");
    expect(card).not.toContain("flex-wrap");
    expect(rule(desktopEnded(), ".cc-ended-main {")).toContain("flex: 1;");
  });
});
