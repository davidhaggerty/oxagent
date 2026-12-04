// Toast width (F-DEL-15). The failure TTL is 5000ms and `.toast` had no
// max-width anywhere in its chain: `.toast-container` is `left: 50% /
// translateX(-50%)` with no width, and a flex item's `min-width: auto`
// refuses to shrink — so a failure message carrying a full provider error
// after its colon grew past BOTH viewport edges, auto-dismissed after five
// seconds, and was never readable. An acknowledgment the operator cannot
// read is not an acknowledgment.
//
// Source-pinned rather than rendered: happy-dom has no layout, so the width
// contract is checked where it lives — in the stylesheet.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function rule(selector) {
  const at = css.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

describe("a long failure toast stays on screen", () => {
  it("the toast is bounded to the gutter", () => {
    const body = rule(".toast {");
    expect(body).toMatch(/max-width:\s*min\(\s*560px,\s*calc\(100vw - 32px\)\s*\)/);
  });

  it("its text can actually wrap — min-width: auto is what blocks it", () => {
    // Without this the max-width above clips nothing: the flex child refuses
    // to shrink below its content and pushes the dismiss buttons off-screen.
    expect(rule(".toast > span")).toContain("min-width: 0");
    expect(rule(".toast > span")).toContain("overflow-wrap: anywhere");
  });

  it("the container stays widthless, so the bound belongs on the toast", () => {
    // The container is the centring mechanism (left:50% + translateX(-50%)),
    // not the constraint. If someone adds a width here the toast would be
    // centred inside it and the per-toast bound would be redundant.
    const body = rule(".toast-container {");
    expect(body).not.toContain("max-width");
    expect(body).not.toMatch(/width:\s*\d/);
  });

  it("failure still gets the longer window it needs to be read", () => {
    const body = /function toastTtl[\s\S]{0,2000}?\n}/.exec(
      readFileSync(join(import.meta.dirname, "..", "render", "_internal.js"), "utf8"),
    );
    expect(body, "toastTtl must still exist").not.toBeNull();
    expect(body[0]).toContain('type === "bad" ? 5000');
  });

  it("the window scales with the failure's own length, and is capped", () => {
    // The measured basis: ~73 chars per wrapped line at 13px inside the
    // #1551 bound, ~15 chars/s comfortable — 5000ms covers ~75 chars, which
    // every literal failure string fits. An interpolated provider error runs
    // to hundreds of characters and needs more. The cap exists so a
    // pathological dump cannot pin a toast to the screen for ever.
    const src = readFileSync(join(import.meta.dirname, "..", "render", "_internal.js"), "utf8");
    expect(src).toContain("Math.ceil(String(message).length / 73)");
    expect(src).toContain("(lines - 4) * 800");
    expect(src).toContain("12000");
  });

  it("a short failure keeps the base window — nothing grows for nothing", () => {
    const src = readFileSync(join(import.meta.dirname, "..", "render", "_internal.js"), "utf8");
    const gate = /if \(type === "bad" && message\) \{[\s\S]{0,200}?\n  \}/.exec(src);
    expect(gate, "the extension must be gated, not unconditional").not.toBeNull();
    expect(gate[0]).toContain("lines > 4");
  });

  it("the bound it depends on is still in place", () => {
    // The 73 chars/line figure is only true because #1551 bounded the toast;
    // if the width goes, the reading-time arithmetic goes with it.
    expect(rule(".toast {")).toMatch(/max-width:\s*min\(/);
  });

  it("no shipped path can feed a toast a multi-kilobyte dump", () => {
    // The card that led here asked whether a pathological error could grow a
    // toast past the top of the viewport. It cannot: every failure message is
    // built from a response body truncated to 300 characters BEFORE it ever
    // reaches a toast, so the worst case is ~350 chars — about five wrapped
    // lines, which toastTtl's own extension (+800ms over four) already
    // covers. Pinned because removing any one `slice(0, 300)` silently
    // reopens the question this card answered with "no".
    const api = readFileSync(join(import.meta.dirname, "..", "api.js"), "utf8");
    const truncations = api.match(/\.slice\(0, 300\)/g) || [];
    expect(truncations.length, "the body truncation at every failure site").toBeGreaterThanOrEqual(3);
    expect(api).toContain("String(text).slice(0, 300)");
  });
});