// Command Center zero-runs empty state alignment (DECK-32).
//
// Before: a bare `<p class="empty">` sat under the hero. It inherited the UA
// paragraph margin on top of the float body's token gap, unlike the analytics
// empty card (`.analytics-card .empty { margin: 0; }` inside 14px of padding),
// and its copy described the gap without naming the next action.
//
// After: the same state carries a `.cc-empty` marker, the message's margin is
// zeroed with its vertical inset on the spacing ladder, and the copy ends with
// the analytics family's next-step clause. Spacing is source-pinned: happy-dom
// has no layout, so the CSS contract is checked where the webview reads it.

import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state, parse } from "./_harness.js";
import { commandCenterPanel } from "../render/command-center.js";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function rule(selector) {
  const at = css.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

function declarations(body) {
  return Object.fromEntries(
    body
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .split(";")
      .map((line) => line.trim())
      .filter((line) => line.includes(":"))
      .map((line) => {
        const at = line.indexOf(":");
        return [line.slice(0, at).trim(), line.slice(at + 1).trim()];
      }),
  );
}

beforeEach(() => {
  localStorage.clear();
  state.commandCenter = {
    runs: [],
    recentlyEnded: [],
    loading: false,
    error: null,
    lastRefresh: null,
    endedFilter: "all",
    endedLimit: 40,
  };
});

describe("Command Center zero-runs empty state", () => {
  it("keeps the reason and teaches the same next step as analytics, with no button", () => {
    const empty = parse(commandCenterPanel()).querySelector("p.empty.cc-empty");
    expect(empty).not.toBeNull();
    // The exact reason clause is the pre-existing render contract; the
    // following sentence is the analytics family's teaching clause.
    expect(empty.textContent).toContain("Nothing in flight — every session is idle.");
    expect(empty.textContent).toContain("Run an agent or a benchmark.");
    // The composer is already on screen here: an in-card CTA would duplicate
    // it, so the line teaches in words only (unlike the benchmark board).
    expect(empty.querySelector("button")).toBeNull();
  });

  it("zeros its margin and takes its vertical inset from the spacing ladder", () => {
    const empty = declarations(rule(".cc-empty {"));
    // `.analytics-card .empty { margin: 0; }` — no UA paragraph margin.
    expect(empty.margin).toBe("0");
    // The analytics card's 14px inset, spelled as its spacing-ladder token.
    expect(empty.padding).toBe("var(--space-7) 0");
    expect(css).toMatch(/--space-7:\s*14px;/);
    expect(css).toMatch(/\.analytics-card \.empty\s*\{\s*margin:\s*0;\s*\}/);
  });

  it("leaves loading and error states on their own branches", () => {
    state.commandCenter.loading = true;
    let node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-empty")).toBeNull();
    expect(node.querySelector("p.empty .spinner")).not.toBeNull();

    state.commandCenter.loading = false;
    state.commandCenter.error = "gateway unreachable";
    node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-empty")).toBeNull();
    // The error keeps a distinct Retry CTA — it is not the settled empty.
    expect(node.querySelector(".cc-error button[data-action='command-refresh']")).not.toBeNull();
  });

  it("stays out of the ended filter's own empty state", () => {
    state.commandCenter.endedFilter = "bench";
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-empty")).toBeNull();
    expect(node.querySelector(".cc-ended-empty")).not.toBeNull();
  });
});
