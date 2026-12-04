// CSS regression pin for the chat workspace grid: the goal overlay shares the
// transcript's cell (row 3, column 1) by design — it hangs over the transcript
// via z-index paint. Grid placement seats explicit-column items BEFORE
// auto-column ones, so if the transcript (or any other workspace child) is
// left auto-column, the overlay claims column 1 and the auto item is pushed
// into an implicit column 2 — the workspace splits horizontally and the chat
// renders in a narrow right-hand rail. Every `.chat-workspace >` child must
// pin grid-column: 1 so the single-column layout is structural.
import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");

const workspaceChildren = [
  ".error-banner",
  ".swarm-banner",
  ".chat-header",
  ".transcript-chat",
  ".composer",
  ".transcript-benchmarks",
  ".run-view-tabs",
  ".run-view",
];

// Every `.chat-workspace > …` rule block in the stylesheet (selector + body).
const workspaceRules = css.match(/\.chat-workspace > [^{]+\{[^}]*\}/g) ?? [];

describe("chat workspace grid columns", () => {
  it("pins every workspace child to column 1", () => {
    const pinRule = workspaceRules.find((block) => block.includes("grid-column: 1"));
    expect(pinRule).toBeTruthy();
    for (const child of workspaceChildren) {
      expect(pinRule).toContain(child);
    }
  });

  it("keeps the goal overlay sharing the transcript's cell", () => {
    // The BASE rule — anchored to line start, because the delegation-mode
    // shift (`.chat-workspace--delegating > .goal-overlay`) also contains
    // the bare selector and sits earlier in the file.
    const overlay = css.match(/^\.goal-overlay \{([^}]*)\}/m)[1];
    expect(overlay).toMatch(/grid-row:\s*3\s*;/);
    expect(overlay).toMatch(/grid-column:\s*1\s*;/);
    // The delegating shift keeps the overlay tracking the transcript's row
    // wherever the tab strip pushes it.
    const shift = css.match(/\.chat-workspace--delegating > \.goal-overlay \{([^}]*)\}/);
    expect(shift?.[1]).toMatch(/grid-row:\s*4\s*;/);
  });

  it("shifts every below-header surface one row under the delegation tabs", () => {
    // The tab strip owns row 3 unconditionally (it only renders while a
    // delegation is live, and the workspace modifier is toggled with it).
    const tabs = css.match(/\.chat-workspace > \.run-view-tabs \{([^}]*)\}/);
    expect(tabs?.[1] ?? "").toMatch(/grid-row:\s*3\s*;/);
    // Every surface below the header shifts one row down under the modifier.
    for (const [cls, row] of [
      ["transcript-chat", 4],
      ["goal-overlay", 4],
      ["run-view", 4],
      ["composer", 5],
    ]) {
      const block = css.match(new RegExp(`\\.chat-workspace--delegating > \\.${cls} \\{([^}]*)\\}`));
      expect(block?.[1] ?? "").toMatch(new RegExp(`grid-row:\\s*${row}\\s*;`));
    }
    // The extra row the tab strip owns is declared as its own template, so the
    // body keeps the flexible track instead of the composer sitting in it.
    const template = css.match(/\.chat-workspace--delegating \{([^}]*)\}/);
    expect(template?.[1] ?? "").toMatch(/grid-template-rows:\s*auto auto auto minmax\(0, 1fr\) auto\s*;/);
  });

  it("keeps the run activity strip out of the workspace's row ladder", () => {
    // One line of type rides inside the composer's notices row
    // (`.composer-notices > .run-activity`); as a grid child it earned a track
    // — two 16px gaps plus padding for 17px of text — and the composer sat
    // behind that dead band.
    expect(css).not.toMatch(/\.chat-workspace > \.run-activity \{/);
    expect(css).not.toMatch(/\.chat-workspace--delegating > \.run-activity \{/);
    expect(css).toMatch(/\n\.composer-notices > \.run-activity \{/);
  });

  it("keeps the header-less row span off the bench cell pane's header", () => {
    // The benchmarks/analytics TAB spans rows 2.. with nothing above it; the
    // bench CELL pane renders the same .transcript-benchmarks section WITH a
    // header over it. A span covering row 2 there lays the transparent scroll
    // box across the header — the header still paints through, but the box
    // intercepts every click aimed at it, so the Back button is visible yet
    // dead. The span must exclude the marked cell section, and the cell
    // section must take the flexible row like .transcript-chat.
    const span = css.match(/\.chat-workspace > \.transcript-benchmarks:not\(\[data-bench-cell\]\) \{([^}]*)\}/);
    expect(span?.[1] ?? "").toMatch(/grid-row:\s*2 \/ -1\s*;/);
    const cell = css.match(/\.chat-workspace > \.transcript-benchmarks\[data-bench-cell\] \{([^}]*)\}/);
    expect(cell?.[1] ?? "").toMatch(/grid-row:\s*3\s*;/);
  });
});
