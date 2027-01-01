// Phone-viewport contract (the ≤640px sheet threshold shared with
// SHEET_VIEWPORT_MAX in float-gesture.js). Three things the phone ladder has to
// hold, all invisible to a desktop-width test run:
//
//   1. A float window on a phone IS the viewport. The chrome fits the box
//      gutter to gutter; what is left for CSS is the affordances (the resize
//      grips are dead targets once the geometry is fixed) and the box floor
//      (a 280px min-width cannot fit a 260px phone once the gutters are
//      taken). The height cap has to carry BOTH units — iOS Safari sizes
//      100vh to the largest viewport, so a vh-only cap hides the sheet's own
//      footer under the browser chrome.
//   2. The chat pane is the pane's width. An `auto` grid track's minimum is
//      its content's min-content, and the workspace's children size themselves
//      in percentages (.centered's `calc(100% - 48px)`) — which are indefinite
//      while the track is being sized — so one long nowrap tool row inflates
//      the whole track (a 306px phone pane measures 493px without the cap) and
//      every row past that width hard-clips at the pane edge. Same for the run
//      view's stacked column, which carries the same rows.
//   3. A tool row ellipsizes instead of clipping mid-word: the label group
//      shrinks and clips, and on a phone its second line (the target) is a BOX
//      capped to that line — an inline <code> ignores max-width and
//      text-overflow, so a nowrap path would stop mid-word at the pane edge.
//
// The threshold is asserted against the exported constant, so moving the
// breakpoint in JS without moving the CSS (or the reverse) fails here.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { SHEET_VIEWPORT_MAX } from "../float-gesture.js";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8").replace(/\r\n/g, "\n");

/// Every rule body inside a block headed by `head` — brace matched, so the
/// ladder's nesting doesn't confuse the scan.
function blocksFrom(head) {
  const bodies = [];
  let from = 0;
  for (;;) {
    const start = css.indexOf(head, from);
    if (start === -1) return bodies;
    const open = css.indexOf("{", start);
    let depth = 0;
    for (let i = open; i < css.length; i += 1) {
      if (css[i] === "{") depth += 1;
      else if (css[i] === "}") {
        depth -= 1;
        if (depth === 0) {
          bodies.push(css.slice(open + 1, i));
          from = i + 1;
          break;
        }
      }
    }
    from = start + head.length;
  }
}

/// Every rule body inside the `@media (max-width: <max>px)` blocks.
function mediaBodies(max) {
  return blocksFrom(`@media (max-width: ${max}px)`);
}

/// The declaration block of the first top-level rule matching `selector`.
function rule(selector) {
  const start = css.indexOf(`${selector} {`);
  expect(start, `${selector} is declared`).toBeGreaterThan(-1);
  return css.slice(start, css.indexOf("}", start));
}

const phone = mediaBodies(SHEET_VIEWPORT_MAX).join("\n");

describe("phone sheets (float windows on a phone)", () => {
  it("the CSS breakpoint and the JS fit threshold are one number", () => {
    expect(SHEET_VIEWPORT_MAX).toBe(640);
    expect(phone).toContain(".float-window {");
  });

  it("drops the box floor the fitted width would fight, and caps the height in vh AND dvh", () => {
    expect(rule(".float-window")).toContain("min-height: 220px");
    expect(phone).toContain("min-width: 0");
    expect(phone).toContain("max-height: calc(100vh - 16px)");
    expect(phone).toContain("max-height: calc(100dvh - 16px)");
    // dvh must come second so an engine without it keeps the vh cap.
    expect(phone.indexOf("max-height: calc(100vh - 16px)"))
      .toBeLessThan(phone.indexOf("max-height: calc(100dvh - 16px)"));
  });

  it("hides every resize affordance — the gestures are refused below the same threshold", () => {
    for (const selector of [".float-window-resize,", ".float-window-resize-edge,", ".float-window-grip "]) {
      expect(phone).toContain(selector);
    }
    expect(phone).toContain("display: none");
  });

  it("stops the title bar advertising a drag it refuses", () => {
    expect(phone).toContain(".float-window-bar { cursor: default; }");
  });
});

describe("the chat pane stays the pane's width", () => {
  it("the workspace track is minmax(0, …), never the content's min-content", () => {
    expect(rule(".chat-workspace")).toContain("grid-template-columns: minmax(0, 1fr)");
    // Every workspace child pins column 1 (chat-workspace-grid.test.js), so
    // one explicit track is the whole layout — the implicit `auto` track is
    // what a long nowrap row inflated.
    expect(rule(".chat-workspace")).toContain("grid-template-rows: auto auto minmax(0, 1fr) auto");
  });

  it("the run view's stacked column is capped too — it carries the same rows", () => {
    const stacked = mediaBodies(1100).join("\n");
    expect(stacked).toContain(".run-view { grid-template-columns: minmax(0, 1fr); overflow-y: auto; }");
  });
});

describe("tool rows on a narrow transcript", () => {
  it("the label group shrinks and clips to an ellipsis instead of running off the pane", () => {
    const verb = rule(".tc-verb");
    expect(verb).toContain("flex: 0 1 auto");
    expect(verb).toContain("min-width: 0");
    expect(verb).toContain("overflow: hidden");
    expect(verb).toContain("text-overflow: ellipsis");
    // Desktop keeps the single nowrap row: the target's own 60ch cap is
    // advisory, and the group's edge is what ellipsizes.
    expect(verb).toContain("white-space: nowrap");
  });

  it("on a phone the target breaks to its own line as a box that can ellipsize", () => {
    expect(phone).toContain(".tc-verb { white-space: normal; }");
    expect(phone).toContain(".tc-target { display: inline-block; max-width: 100%; }");
  });
});

describe("phone composer density", () => {
  it("tightens the control cluster so the transcript keeps the height", () => {
    // Token steps only: an off-token px here trips the off-token spacing
    // ratchet (test/ui-metrics.test.js), and 8px of draft box is not worth a
    // second owner on this line.
    expect(phone).toContain(".composer { gap: var(--space-3); }");
    expect(phone).toContain(".composer-footer { gap: var(--space-3); }");
  });
});

describe("the Command Center board on a phone", () => {
  // The board is a two-column row whose trailing column is `flex: none` +
  // nowrap. On a 390px phone that column is wider than the screen, so the
  // panel overflowed horizontally and the headline — the one thing the
  // operator scans for — was crushed beside it. The row stacks instead.
  it("stacks the ended row so the trailing column cannot outrun the pane", () => {
    expect(phone).toContain(".cc-ended-card { flex-wrap: wrap; align-items: flex-start; }");
    expect(phone).toContain(".cc-ended-main { flex: 1 1 100%; }");
    expect(phone).toContain(".cc-ended-side {");
    expect(phone).toContain("flex: 1 1 100%");
    expect(phone).toContain(".cc-ended-meta { white-space: normal; }");
  });

  // iOS HIG: 44pt minimum tap target. The thread title and the verbs are bare
  // text buttons on a panel driven one-handed. It is reached with ladder
  // PADDING, not a literal min-height — the control-height ladder tops out at
  // 32px and its census pins three steps, so a 44px step is not available.
  it("grows the headline and the verbs to the 44pt tap minimum", () => {
    expect(phone).toContain(".cc-thread {");
    expect(phone).toContain("padding: var(--space-7) 0");
    expect(phone).toContain(".cc-ended-side .cc-ended-restart,");
    expect(phone).toContain(".cc-card-controls button { padding: var(--space-5) var(--space-6); }");
  });

  // The headline is body text and wears the highest-contrast ink; the accent
  // is reserved for the interactive state. Tinting it orange made the one
  // thing the operator scans for the hardest to read.
  it("keeps the thread title in high-contrast ink, tinting only on hover/focus", () => {
    const title = rule(".cc-thread");
    expect(title).toContain("color: var(--text-strong)");
    // The accent must not survive as the resting colour of the headline.
    expect(title).not.toContain("letter-spacing: -0.01em; color: var(--accent-bright)");
    // Hover and focus tint — a SIBLING rule, so it is asserted on the sheet.
    expect(css).toContain(".cc-thread:hover,\n.cc-thread:focus-visible { color: var(--accent-bright); text-decoration: underline; }");
  });

  // 10px status/kind/meta ink is below the iOS caption floor.
  it("lifts the 10px board ink to the caption floor on a phone", () => {
    expect(phone).toContain(".cc-kind, .cc-status, .cc-last-refresh");
    expect(phone).toContain("font-size: var(--fs-footnote)");
  });
});

describe("the approval question card on a phone", () => {
  // A held run waits on the question card, so it is the one surface a phone
  // operator must be able to operate one-handed: full-width stacked options
  // at the tap floor, and an answer input at the anti-zoom floor (iOS Safari
  // zooms the viewport for any focused input under 16px and often fails to
  // restore — taps then land off-target and the questions became
  // unanswerable).
  it("stacks the options full-width and lifts the input to the anti-zoom floor", () => {
    expect(phone).toContain(".approval-question-options { flex-direction: column; }");
    expect(phone).toContain(
      ".approval-question-option { width: 100%; text-align: left; padding: var(--space-4) var(--space-5); }",
    );
    // The answer field's size comes from the app-wide field floor: every
    // input/select/textarea sits at 16px under pointer:coarse, which is what
    // suppresses iOS's focus zoom (it covers this input and, with the same
    // rule, the Settings and Providers sheets that were unusable without it).
    expect(blocksFrom("@media (pointer: coarse)").join("\n")).toContain(
      "textarea { font-size: 16px !important; }",
    );
  });
});

describe("float-window viewport bounds", () => {
  // The chrome template clamps a restored POSITION, but the box itself was
  // allowed past the viewport: a persisted wide arrangement restored on a
  // smaller desktop window carried the close button and the run verbs
  // (Pause/Cancel) off the right edge — unreachable, so the window could not
  // be closed from its own chrome.
  it("bounds the box to the viewport in the base rule", () => {
    const win = rule(".float-window");
    expect(win).toContain("max-width: calc(100vw - 16px)");
    expect(win).toContain("max-height: calc(100vh - 16px)");
    expect(win).toContain("max-height: calc(100dvh - 16px)");
  });
});

describe("the approval sheet on a phone", () => {
  // A held run waits on these cards, so on a phone they are a SHEET: fixed to
  // the viewport's bottom edge above a scrim, one rung above the floater tier
  // (201) so the pair clears every float window (whose raise counter clamps
  // at 189), below the modals.
  it("presents the stack as a fixed bottom sheet over a scrim", () => {
    expect(phone).toContain(".approval-floater-stack {");
    expect(phone).toContain("z-index: 201");
    expect(phone).toContain(".approval-floater-stack::before");
    expect(phone).toContain("background: rgba(0, 0, 0, 0.42)");
    // Notch/house-indicator insets ride the positioning itself (CSS env()
    // carries no fallback — the preceding declaration is the fallback).
    expect(phone).toContain("env(safe-area-inset-bottom)");
  });

  it("hides the fold bar and keeps the fold in the desktop complement", () => {
    // Reading behind the sheet is not the question a phone asks — the sheet is
    // deliberate, and its scrim already owns the screen. Folding there would
    // leave a scrim over a HIDDEN stack: a screen with nothing on it and no way
    // back, since the bar is the only control. So the bar is hidden at this
    // threshold and the fold's own rules sit in its complement — one number,
    // so the two cannot drift apart.
    expect(phone).toContain(".approval-floater-stack-bar { display: none; }");
    const desktop = blocksFrom(`@media (min-width: ${SHEET_VIEWPORT_MAX + 1}px)`).join("\n");
    expect(desktop).toContain(".approval-floater-stack--folded .approval-floater { display: none; }");
    expect(desktop).toContain(".approval-floater-stack--folded {");
  });
});

describe("the composer pill row on a phone", () => {
  // The desktop footer wraps pills into ~4 stacked rows on a phone — a fifth
  // of the screen spent on chrome. The wrapper stays display:contents (a
  // scroll strip would clip the pill popovers — they are absolute inside
  // each pill), and the phone ladder tightens the pill padding a rung so
  // more pills land per row.
  it("tightens the pills through the wrapper, wrapper transparent on desktop", () => {
    expect(css).toContain(".composer-pills { display: contents; }");
    expect(phone).toContain(".composer-pills > *,");
    expect(phone).toContain("padding-block: var(--space-2);");
  });
});

describe("sheet ergonomics", () => {
  it("sheets arrive from the bottom edge, and the body clears the home indicator", () => {
    expect(css).toContain("@keyframes sheet-in");
    expect(phone).toContain("animation: sheet-in");
    expect(phone).toContain("padding-bottom: max(var(--space-6), env(safe-area-inset-bottom))");
  });

  // One threshold, two modules: the gesture layer fits sheets against it and
  // api.js slows the Command Center poll with it — both read viewport.js.
  it("keeps the phone threshold single-sourced (viewport.js)", () => {
    const gesture = readFileSync(join(import.meta.dirname, "..", "float-gesture.js"), "utf8");
    const viewport = readFileSync(join(import.meta.dirname, "..", "viewport.js"), "utf8");
    const api = readFileSync(join(import.meta.dirname, "..", "api.js"), "utf8");
    expect(viewport).toContain("export const SHEET_VIEWPORT_MAX = 640");
    expect(gesture).toContain('from "./viewport.js"');
    expect(api).toContain("isSheetViewport() ? COMMAND_CENTER_POLL_MS_PHONE : COMMAND_CENTER_POLL_MS");
  });
});
