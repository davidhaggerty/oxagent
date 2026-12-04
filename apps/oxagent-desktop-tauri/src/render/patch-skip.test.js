// patch() identical-HTML fast path (e2e audit F3): a re-render producing the
// same markup as the last patch must skip the morphdom walk entirely. The
// behavioral contract: node identity survives, and a genuinely-changed patch
// still applies.
//
// Also pinned here: the keyed-<details> open-state tracker. morphdom
// re-imposes the template's `open` attribute on every patch, which would
// snap a disclosure the user toggled mid-stream (reasoning trace, plan strip)
// back within one frame. A keyed <details> (data-details-key) keeps the
// user's state across re-patches; a template INTENT change still wins so the
// auto-open/auto-fold behaviors (reasoning trace) keep firing.

import { describe, it, expect } from "vitest";
import { patch, detailsOpenAttr } from "./_internal.js";

describe("patch identical-HTML fast path", () => {
  it("preserves node identity across an identical re-patch", () => {
    const root = document.createElement("div");
    patch(root, '<button type="button" id="x" class="approval-floater">Approve</button>');
    const before = root.querySelector("#x");
    patch(root, '<button type="button" id="x" class="approval-floater">Approve</button>');
    expect(root.querySelector("#x")).toBe(before);
  });

  it("still applies when the markup actually changes", () => {
    const root = document.createElement("div");
    patch(root, '<button type="button" id="x">Approve</button>');
    patch(root, '<button type="button" id="x">Deny</button>');
    expect(root.querySelector("#x").textContent).toBe("Deny");
  });

  it("clears on empty and can re-render afterwards", () => {
    const root = document.createElement("div");
    patch(root, "<p>one</p>");
    patch(root, "");
    expect(root.children).toHaveLength(0);
    patch(root, "<p>two</p>");
    expect(root.textContent).toBe("two");
  });
});

describe("patch keyed-<details> open-state tracking", () => {
  it("keeps a user-opened disclosure open across changed re-patches", () => {
    const root = document.createElement("div");
    patch(root, `<details${detailsOpenAttr("plan:s1")}><summary>t</summary><ul><li>x</li></ul></details>`);
    // The user clicks the summary: the live element opens.
    root.querySelector("details").open = true;
    // A mid-stream re-render: content changed, template still says closed.
    patch(root, `<details${detailsOpenAttr("plan:s1")}><summary>t</summary><ul><li>x</li><li>y</li></ul></details>`);
    expect(root.querySelector("details").open).toBe(true);
  });

  it("keeps a user-collapsed disclosure collapsed when the template says open", () => {
    const root = document.createElement("div");
    patch(root, `<details${detailsOpenAttr("reasoning:live:s1", true)}><summary>t</summary><p>a</p></details>`);
    expect(root.querySelector("details").open).toBe(true);
    // The operator collapses the thinking trace mid-stream.
    root.querySelector("details").open = false;
    // Next delta frame: template STILL auto-opens (status is still reasoning)
    // but the user's collapse wins.
    patch(root, `<details${detailsOpenAttr("reasoning:live:s1", true)}><summary>t</summary><p>ab</p></details>`);
    expect(root.querySelector("details").open).toBe(false);
  });

  it("lets a template intent change win (auto-fold fires)", () => {
    const root = document.createElement("div");
    patch(root, `<details${detailsOpenAttr("reasoning:live:s1", true)}><summary>t</summary><p>a</p></details>`);
    expect(root.querySelector("details").open).toBe(true);
    // The answer starts streaming: the template folds the trace. The user
    // didn't toggle it, so the template's new intent applies.
    patch(root, `<details${detailsOpenAttr("reasoning:live:s1", false)}><summary>t</summary><p>a</p></details>`);
    expect(root.querySelector("details").open).toBe(false);
  });

  it("leaves unkeyed details on the old template-imposed behavior", () => {
    const root = document.createElement("div");
    patch(root, "<details><summary>t</summary><p>a</p></details>");
    root.querySelector("details").open = true;
    patch(root, "<details><summary>t</summary><p>ab</p></details>");
    // No key → morphdom re-imposes the template state, as before.
    expect(root.querySelector("details").open).toBe(false);
  });
});
