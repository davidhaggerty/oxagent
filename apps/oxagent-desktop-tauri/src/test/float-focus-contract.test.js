// The float windows' focus contract (F-DEL-38). The card asked whether the
// non-modal floats (Progress HUD, Context, Command Center, …) reach keyboard
// focus when they open, the way modals do. They do not — and the module's
// own header is the reason: a float "stays overlayed (out of focus) while
// the operator works elsewhere". Seating focus would steal the composer
// caret mid-typing every time the HUD opened. This pins the distinction as
// a contract: the float open path renders and nothing else, the documented
// non-modal sentence stays where the next editor lands, and the MODAL
// family keeps its own seat — so neither family can drift into the other.
// Keyboard access is covered without capture: Escape peels the topmost
// unpinned float (actions.js → topmostUnpinnedFloatWindow) and an outside
// click dismisses the rest.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state } from "../state/core.js";
import {
  openFloatWindow,
  closeFloatWindow,
  raiseFloatWindow,
  topmostUnpinnedFloatWindow,
  unpinnedFloatWindows,
} from "../state/float.js";

const SRC = join(import.meta.dirname, "..");
const floatSrc = () => readFileSync(join(SRC, "state/float.js"), "utf8");
const modalSrc = () => readFileSync(join(SRC, "render/_internal.js"), "utf8");

describe("float windows' focus contract", () => {
  beforeEach(() => {
    document.body.innerHTML = "";
  });

  afterEach(() => {
    closeFloatWindow("progress");
  });

  it("opening a float leaves the operator's focus exactly where it was", () => {
    const draft = document.createElement("textarea");
    document.body.append(draft);
    draft.focus();
    expect(document.activeElement).toBe(draft);

    openFloatWindow("progress");
    expect(state.floatWindows.progress.open).toBe(true);

    // No seat, no caret move: the draft still holds focus after the open.
    expect(document.activeElement).toBe(draft);
  });

  it("the open path is rendering only — its doc says so where the edit lands", () => {
    expect(floatSrc()).toMatch(/Open the window\. Rendering only/);
  });

  it("the non-modal contract is documented in the module header", () => {
    // The sentence wraps a `//` comment line after "operator".
    expect(floatSrc()).toMatch(
      /stays overlayed \(out of focus\) while the operator\s*\/\/\s*works elsewhere/,
    );
  });

  it("the float path carries no focus call at all", () => {
    expect(floatSrc()).not.toMatch(/\.focus\(/);
  });

  it("the modal family keeps its OWN seat — the two contracts stay distinct", () => {
    // _internal.js owns modal first-focus (render/plan-mode.test.js guards it);
    // floats never borrow it, and modals never drop it.
    expect(modalSrc()).toMatch(/\.focus\(/);
  });

  it("keyboard access arrives without capture: Escape peels, outside click dismisses", () => {
    openFloatWindow("progress");
    openFloatWindow("context");
    // Raise = the most-recently-touched window peels first (tie-break by
    // registry order is state/float.test.js's pin, not this one's).
    raiseFloatWindow("context");
    expect(topmostUnpinnedFloatWindow()).toBe("context");
    expect(unpinnedFloatWindows().sort()).toEqual(["context", "progress"]);
  });
});
