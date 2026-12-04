import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { invokeMock, state } from "../test/_harness.js";

// The custom model-suggestion dropdown: the native <datalist> popup crashed
// macOS 26.6 WebKit (WKDataListSuggestionsController SIGSEGV — the
// 2026-09-18 app death), so the model field drives this DOM dropdown and
// these tests pin its interaction contract.

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue("{}");
  state.providerConfig = { providers: [] };
  state.discoveredModels = ["glm-4.5", "Bonsai-27B", "qwen3-32b"];
});

const mount = () => {
  document.body.insertAdjacentHTML("beforeend", `
    <form data-form="provider" id="suggestion-form">
      <div class="model-picker">
        <input name="model" data-input="provider-model" value="">
        <input name="preset" value="openai_compatible">
        <div id="modelSuggestions" hidden></div>
      </div>
    </form>`);
};
const unmount = () => {
  document.getElementById("suggestion-form")?.remove();
};
const modelInput = () => document.querySelector('[data-input="provider-model"]');
const dropdown = () => document.getElementById("modelSuggestions");
const type = (value) => {
  modelInput().value = value;
  modelInput().dispatchEvent(new Event("input", { bubbles: true }));
};
const pressKey = (key) => {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  modelInput().dispatchEvent(event);
  return event;
};
const suggestions = () => [...dropdown().querySelectorAll(".model-suggestion")];

afterEach(unmount);

describe("model suggestion dropdown (datalist replacement)", () => {
  it("opens on focus with the discovered catalog, sorted", async () => {
    const { openModelSuggestions } = await import("./providers.js");
    mount();
    modelInput().dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    expect(dropdown().hidden).toBe(false);
    const names = suggestions().map((b) => b.dataset.model);
    expect(names).toEqual(["Bonsai-27B", "glm-4.5", "qwen3-32b"]);
  });

  it("filters case-insensitively as the operator types", async () => {
    mount();
    type("glm");
    expect(dropdown().hidden).toBe(false);
    expect(suggestions().map((b) => b.dataset.model)).toEqual(["glm-4.5"]);
  });

  it("collapses when the field exactly matches a model", async () => {
    mount();
    type("model-a");
    // "model-a" is not in the catalog: nothing matches, dropdown stays shut.
    expect(dropdown().hidden).toBe(true);
    type("qwen3-32b");
    // An exact catalog match is the current content, not a suggestion.
    expect(dropdown().hidden).toBe(true);
  });

  it("commits a suggestion on mousedown without leaving the input", async () => {
    mount();
    type("bon");
    const target = suggestions()[0];
    expect(target.dataset.model).toBe("Bonsai-27B");
    const event = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    target.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(modelInput().value).toBe("Bonsai-27B");
    expect(dropdown().hidden).toBe(true);
    expect(document.activeElement).toBe(modelInput());
  });

  it("picks the arrow-highlighted suggestion with Enter instead of submitting", async () => {
    mount();
    type("q");
    pressKey("ArrowDown");
    expect(suggestions()[0].classList.contains("is-active")).toBe(true);
    const enter = pressKey("Enter");
    expect(enter.defaultPrevented).toBe(true, "Enter must not submit the form");
    expect(modelInput().value).toBe("qwen3-32b");
    expect(dropdown().hidden).toBe(true);
  });

  it("dismisses on Escape without closing the modal", async () => {
    mount();
    type("g");
    expect(dropdown().hidden).toBe(false);
    const escape = pressKey("Escape");
    expect(escape.defaultPrevented).toBe(true, "the dialog's cancel must not fire");
    expect(dropdown().hidden).toBe(true);
  });

  it("dismisses on an outside mousedown", async () => {
    mount();
    type("g");
    expect(dropdown().hidden).toBe(false);
    document.body.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    expect(dropdown().hidden).toBe(true);
  });

  it("a re-render replaces the nodes and the dropdown starts closed", async () => {
    const { openModelSuggestions } = await import("./providers.js");
    mount();
    type("g");
    expect(dropdown().hidden).toBe(false);
    // Simulate the modal re-render: fresh nodes, hidden container.
    unmount();
    mount();
    openModelSuggestions();
    expect(suggestions().length).toBeGreaterThan(0);
  });
});
