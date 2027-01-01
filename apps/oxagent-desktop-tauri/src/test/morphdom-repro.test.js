import { describe, it, expect } from "vitest";
import { patch } from "../render/_internal.js";

describe("patch (morphdom wrapper)", () => {
  it("patches multiple top-level children into an empty container", () => {
    const root = document.createElement("footer");
    patch(root, `<span class="brand">OxAgent</span><span class="version">v0.2.3</span>`);
    expect(root.children.length).toBe(2);
    expect(root.querySelector(".brand")).not.toBeNull();
    expect(root.querySelector(".version").textContent).toBe("v0.2.3");
  });

  it("diffs: reuses unchanged nodes, replaces changed ones", () => {
    const root = document.createElement("div");
    patch(root, `<p id="a">first</p><p id="b">second</p>`);
    const aBefore = root.querySelector("#a");
    patch(root, `<p id="a">first</p><p id="b">CHANGED</p><p id="c">new</p>`);
    expect(root.querySelector("#a")).toBe(aBefore);
    expect(root.querySelector("#b").textContent).toBe("CHANGED");
    expect(root.querySelector("#c").textContent).toBe("new");
    expect(root.children.length).toBe(3);
  });

  it("excludes the frozen prefix from keyed lookup and clears only the suffix", () => {
    const root = document.createElement("div");
    const original = '<p id="keep">Frozen</p>\n<p>Tail</p>';
    patch(root, original);
    const first = root.firstChild;
    const afterChild = first.nextSibling;
    const visited = new Set();
    patch(root, "<p>Changed</p>", {
      afterChild,
      nodeKey: (element) => {
        visited.add(element);
        return element.id;
      },
    });
    expect(visited.has(first)).toBe(false);
    expect(root.lastChild.textContent).toBe("Changed");
    patch(root, "", { afterChild });
    expect(root.lastChild).toBe(afterChild);
    patch(root, original);
    expect(root.firstChild).toBe(first);
    expect(root.innerHTML).toBe(original);
    afterChild.remove();
    expect(() => patch(root, "", { afterChild })).toThrow("Detached patch boundary");
  });

  it("clears the container when html is empty", () => {
    const root = document.createElement("div");
    patch(root, `<p>content</p>`);
    expect(root.children.length).toBe(1);
    patch(root, "");
    expect(root.children.length).toBe(0);
  });

  it("preserves node identity when the surrounding structure is unchanged", () => {
    // The sidebar search input lives at a fixed position in the template, so a
    // re-render that changes only unrelated content (e.g. the thread list)
    // must reuse the input node — that's what keeps focus/caret alive in a
    // real browser. happy-dom doesn't simulate focus on reused nodes, so node
    // identity is the proxy.
    document.body.innerHTML = `<div id="root"></div>`;
    const root = document.querySelector("#root");
    patch(root, `<div class="wrap"><input data-input="search" value="hello" /><ul><li>old</li></ul></div>`);
    const inputBefore = root.querySelector("input");
    patch(root, `<div class="wrap"><input data-input="search" value="hello" /><ul><li>new</li></ul></div>`);
    expect(root.querySelector("input")).toBe(inputBefore);
    document.body.innerHTML = "";
  });

  it("preserves scrollTop on a reused scroll container across re-renders", () => {
    document.body.innerHTML = `<div id="root"></div>`;
    const root = document.querySelector("#root");
    patch(root, `<div id="transcript" class="scroll">aaa</div>`);
    const scroller = root.querySelector("#transcript");
    Object.defineProperty(scroller, "scrollTop", { writable: true, value: 400 });
    patch(root, `<div id="transcript" class="scroll">aaa-bbb</div>`);
    expect(root.querySelector("#transcript")).toBe(scroller);
    expect(scroller.scrollTop).toBe(400);
    document.body.innerHTML = "";
  });
});
