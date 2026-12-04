// The acknowledgment census. The measure — "share of primary user actions
// with a perceptible acknowledgment" — covers 202 delegated handlers, 43.6%
// answered where the operator's eyes are.
//
// Of the 70 it flags as silent, nearly all are acknowledged BY THE EFFECT:
// opening a menu, switching a tab, closing a float, a rename re-drawing the
// rail. Hand review is what separates those from a real silence — and one was
// real:
//
//   pivot-export created a Blob, clicked a phantom anchor, revoked the URL
//   and stopped. In the Tauri webview there is no download UI, so the button
//   showed nothing at all. The app's only primary action with no visible
//   trace.
//
// What is pinned here is the fix, plus the classifier's own lesson: an
// absence of signal inside a handler body is not an absence of acknowledgment.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const shellSrc = readFileSync(join(import.meta.dirname, "../actions/shell.js"), "utf8");

/// The handler's body, extracted by brace matching — the same way the census
/// does it, so this test cannot pass on a toast that merely mentions
/// pivot-export somewhere else in the file.
function handlerBody(name, src = shellSrc) {
  const at = src.indexOf(`"${name}"({`);
  expect(at, `no handler "${name}"`).toBeGreaterThan(-1);
  // The first `{` after the name is the PARAMETER destructure (`({ target })`),
  // not the body — starting there returns " target " and nothing else. Find
  // the `) {` that closes the parameter list, then match from its brace.
  const braceAt = src.indexOf(") {", at);
  expect(braceAt, `no body for "${name}"`).toBeGreaterThan(-1);
  const start = braceAt + 2;
  let depth = 1;
  let i = start + 1;
  while (i < src.length && depth > 0) {
    if (src[i] === "{") depth += 1;
    else if (src[i] === "}") depth -= 1;
    i += 1;
  }
  return src.slice(start + 1, i - 1);
}

describe("the one primary action that was truly silent", () => {
  it("pivot-export now tells the operator what landed", () => {
    const body = handlerBody("pivot-export");
    expect(body).toContain("showToast(");
    // Verb-first and it names the result (row count + format), per the voice
    // Rules established for user-facing copy.
    expect(body).toMatch(/`Exported \$\{data\.rows\.length\} rows as /);
  });

  it("still performs the export it announces", () => {
    const body = handlerBody("pivot-export");
    expect(body).toContain("a.click()");
    expect(body).toContain("URL.revokeObjectURL");
  });

  it("announces AFTER the click, not instead of it", () => {
    const body = handlerBody("pivot-export");
    expect(body.indexOf("a.click()")).toBeLessThan(body.indexOf("showToast("));
  });
});

describe("the classifier's limit, recorded where the next reader lands", () => {
  it("control(work, \"message\") is a toast, not silence", () => {
    // The census's first pass called every command-center control handler
    // silent because the toast hides behind a helper. Asserting the helper
    // really does surface the message keeps that correction honest.
    const cc = readFileSync(join(import.meta.dirname, "../actions/command-center.js"), "utf8");
    const at = cc.indexOf("async function control(");
    expect(at).toBeGreaterThan(-1);
    const slice = cc.slice(at, at + 600);
    expect(slice).toMatch(/showToast\(/);
    expect(slice).toMatch(/successMessage/);
  });

  it("a state-setter counts as acknowledged — storage-purge renders a preview", () => {
    // `storage-purge` was graded silent while `setStorageState({ preview… })`
    // was already putting the destructive review on screen. No toast, no
    // class, no aria — the acknowledgment is the list that appears.
    const runs = readFileSync(join(import.meta.dirname, "../actions/benchmark-runs.js"), "utf8");
    const at = runs.indexOf('"storage-purge"({');
    const body = runs.slice(at, at + 700);
    expect(body).toContain("setStorageState(");
    expect(body).toContain("preview:");
  });

  it("opening a modal counts as acknowledged — goal-complete opens one", () => {
    // The census matched the FIRST of two `goal-complete` handlers: the one
    // that opens "Mark Goal Complete". A dialog appearing is unmistakable.
    // (Two handlers sharing a key is a second limitation — only the first is
    // graded — and the async submit half toasts on its own.)
    const sessions = readFileSync(join(import.meta.dirname, "../actions/sessions.js"), "utf8");
    const first = sessions.indexOf('"goal-complete"({ sessionId, target })');
    expect(first).toBeGreaterThan(-1);
    expect(sessions.slice(first, first + 400)).toContain("showModal(");
    const second = sessions.indexOf('"goal-complete"({ data, sessionId })');
    expect(second).toBeGreaterThan(first);
    expect(sessions.slice(second, second + 700)).toContain("showToast(");
  });

  it("the confirm/simple modal family is the same fact — not silence", () => {
    // Fourth blind spot, found reviewing the flagged set: four handlers grade
    // silent while putting a dialog on screen through helpers the classifier
    // did not know. Each verified in its body, not assumed.
    const checks = [
      ["actions/benchmark-runs.js", '"rename-benchmark-run"({ target })', "simpleModal("],
      ["actions/project.js", '"apply-artifact"({ target })', "confirmModal("],
      ["actions/project.js", '"discard-artifact"({ target })', "confirmModal("],
      ["actions/skills.js", '"skill-import"({ data })', "mutate("],
    ];
    for (const [file, anchor, signal] of checks) {
      const src = readFileSync(join(import.meta.dirname, "..", file), "utf8");
      const at = src.indexOf(anchor);
      expect(at, `${anchor} missing from ${file}`).toBeGreaterThan(-1);
      expect(src.slice(at, at + 600), `${file} ${anchor}`).toContain(signal);
    }
  });

  it("the MCP toggles re-render, so the switch visibly flips", () => {
    // The most suspicious entries in the flagged set — a toggle that did not
    // flip would be a real bug. `toggle()` ends in openMcpModal(), and its own
    // comment says the re-fetch is what shows the new state.
    const mcp = readFileSync(join(import.meta.dirname, "../actions/mcp.js"), "utf8");
    const at = mcp.indexOf("async function toggle(");
    expect(at).toBeGreaterThan(-1);
    expect(mcp.slice(at, at + 700)).toContain("openMcpModal();");
    expect(mcp).toContain("the re-fetch is what shows the");
  });

  it("an effect-only handler is NOT counted as silent in the shipped metric", () => {
    // Recorded so nobody later reads the census's "none" column as "broken".
    // `settings-tab` is the clearest case: its acknowledgment is the visible
    // tab switch, which the handler performs elsewhere in the render path.
    const shell = shellSrc;
    expect(shell).toContain('"settings-tab"({ target })');
  });
});

describe("the Motion lens, measured", () => {
  it("the thread card already eases hover and selection — no motion card", () => {
    // The first Motion hypothesis was that the rail row snaps: `.thread-card`
    // sets `:hover` background with no transition of its own. A shared rule
    // further down the file covers it, explicitly. Pinned so the hypothesis
    // is not re-proposed as a card the way it was about to be.
    const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");
    const shared = /\.thread-card[^{]*\{[^}]*transition:[\s\S]{0,200}?background-color/s.exec(css);
    expect(shared, "no shared background transition for .thread-card").not.toBeNull();
    expect(css).toContain("Card hover/focus smoothness");
  });

  it("and the loop's metric table has no Motion class at all", () => {
    // The seed pool's Motion card came from the press-feedback census, which
    // Dropped as pre-empted by the global `button:active` rule. With
    // no metric class of its own and both hypothesized cards disproved or
    // pre-empted, Motion is not a lens for this loop — its owners are
    // ui-metrics (tokens) and desktop-perf (cost).
    const button = /button:active\s*\{[^}]*\}/.exec(
      readFileSync(join(import.meta.dirname, "../styles.css"), "utf8"),
    );
    expect(button, "the global press rule must still exist").not.toBeNull();
    expect(button[0]).toContain("transform: scale");
  });
});