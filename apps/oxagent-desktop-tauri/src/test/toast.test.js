// Toast tests: the actionable-toast feature. A toast with an { label, onClick }
// action renders an inline button; clicking it invokes the callback and
// dismisses the toast. Guards the "Run hidden. Click to undo." regression where
// the copy promised an action the toast couldn't perform.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./_harness.js";
import { showToast } from "../render/_internal.js";

describe("actionable toasts", () => {
  beforeEach(() => {
    state.toasts = [];
    document.querySelector("#toastContainer")?.remove();
  });

  it("renders an action button when an action is provided", () => {
    showToast("Run hidden.", "info", { label: "Undo", onClick: () => {} });
    const container = document.querySelector("#toastContainer");
    expect(container).not.toBeNull();
    const actionBtn = container.querySelector("[data-toast-action]");
    expect(actionBtn).not.toBeNull();
    expect(actionBtn.textContent).toBe("Undo");
  });

  it("invokes the callback and dismisses on action click", () => {
    let clicked = false;
    showToast("Run hidden.", "info", { label: "Undo", onClick: () => { clicked = true; } });
    const actionBtn = document.querySelector("#toastContainer [data-toast-action]");
    actionBtn.click();
    expect(clicked).toBe(true);
    // The actionable toast is dismissed after its callback fires.
    expect(state.toasts).toHaveLength(0);
  });

  it("renders no action button when no action is provided", () => {
    showToast("Run unhidden.", "good");
    const container = document.querySelector("#toastContainer");
    expect(container.querySelector("[data-toast-action]")).toBeNull();
  });
});

describe("toast type vocabulary — only canonical types carry semantics", () => {
  // Regression: several call sites used "error"/"success"/"warn" — types with
  // no CSS rule and no role=alert mapping, so error toasts rendered uncolored
  // and weren't announced assertively. Those call sites were normalized to the
  // canonical vocabulary (bad/good/info/live); this test pins the contract so a
  // future "error"-type call site is caught.
  beforeEach(() => {
    state.toasts = [];
    document.querySelector("#toastContainer")?.remove();
  });

  it('a "bad" toast gets role=alert and the toast-bad class', () => {
    showToast("Something broke.", "bad");
    const toast = document.querySelector("#toastContainer .toast");
    expect(toast.getAttribute("role")).toBe("alert");
    expect(toast.classList.contains("toast-bad")).toBe(true);
  });

  it('normalizes the legacy "error" type to "bad"', () => {
    // Regression: call sites pass "error", which had no CSS rule and no
    // role=alert mapping — errors rendered as uncolored info toasts that
    // weren't announced assertively. showToast now maps "error" → "bad".
    showToast("Something failed.", "error");
    const toast = document.querySelector("#toastContainer .toast");
    expect(toast.classList.contains("toast-bad")).toBe(true);
    expect(toast.getAttribute("role")).toBe("alert");
  });

  it('normalizes the legacy "success" type to "good"', () => {
    // L4 sweep: one drift site ("Remote access enabled…") passed
    // "success" — a type with no CSS rule — so the success toast rendered
    // with no semantic tint. showToast maps "success" → "good" as the drift
    // guard; the call site was normalized too.
    showToast("Remote access enabled.", "success");
    const toast = document.querySelector("#toastContainer .toast");
    expect(toast.classList.contains("toast-good")).toBe(true);
    expect(toast.classList.contains("toast-success")).toBe(false);
  });

  it('a "good" toast gets the toast-good class and no alert role', () => {
    showToast("Saved.", "good");
    const toast = document.querySelector("#toastContainer .toast");
    expect(toast.classList.contains("toast-good")).toBe(true);
    expect(toast.getAttribute("role")).toBeNull();
  });
});
