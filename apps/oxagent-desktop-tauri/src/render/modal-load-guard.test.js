// Zombie-modal guard tests (the modal-focus drill's crash root). Every
// loading-stub modal ("Loading…" → fetch → re-render) must not resurrect the
// dialog when the user closes it while the fetch is in flight. Before the
// guard, closing session-settings during its load left the late fetch
// resolution calling showModal() again — the modal reopened by itself and the
// Dialog intercepted the next click (reproduced live in the walk).

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { beginModalLoad, modalLoadAlive, closeModal, showModal } from "../render.js";
import { focusComposerIfIdle } from "../render/chat.js";

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function clickAction(name) {
  const btn = document.createElement("button");
  btn.dataset.action = name;
  document.body.appendChild(btn);
  btn.click();
  btn.remove();
}

beforeEach(() => {
  invokeMock.mockReset();
  state.error = null;
  state.selectedSessionId = "s1";
  if (modal.open) closeModal();
});

describe("modal load guard — close during load", () => {
  it("a late fetch must not reopen a modal the user closed (session-settings)", async () => {
    const fetch1 = deferred();
    invokeMock.mockImplementation(() => fetch1.promise);
    clickAction("session-settings");
    expect(modal.open).toBe(true);

    // User closes the loading stub while the settings fetch is in flight —
    // the production Esc/×/backdrop path.
    closeModal();
    expect(modal.open).toBe(false);

    fetch1.resolve("{}");
    await flush();
    await flush();
    expect(modal.open).toBe(false);
  });

  it("the late error path stays quiet too (checkpoints load fails after close)", async () => {
    const fetch1 = deferred();
    invokeMock.mockImplementation(() => fetch1.promise);
    clickAction("checkpoints");
    expect(modal.open).toBe(true);

    closeModal();
    fetch1.reject(new Error("gateway died"));
    await flush();
    await flush();
    // No zombie reopen AND no stale error toast for a modal nobody is looking at.
    expect(modal.open).toBe(false);
    expect(document.querySelector("#toastContainer .toast")).toBeFalsy();
  });

  it("the load still renders when the modal stays open (no false positive)", async () => {
    invokeMock.mockImplementation(() => Promise.resolve("{}"));
    clickAction("session-settings");
    await flush();
    await flush();
    expect(modal.open).toBe(true);
    // The loading stub was replaced by the settings body (title survives).
    expect(document.querySelector("#modalTitle")?.textContent).toContain("Session Settings");
  });
});

describe("modal load guard — epoch primitives", () => {
  it("closeModal invalidates a captured load token", () => {
    showModal("<p>stub</p>");
    const token = beginModalLoad();
    expect(modalLoadAlive(token)).toBe(true);
    closeModal();
    expect(modalLoadAlive(token)).toBe(false);
  });

  it("an intervening showModal swap invalidates a captured load token", () => {
    showModal("<p>stub</p>");
    const token = beginModalLoad();
    showModal("<p>something else entirely</p>");
    expect(modalLoadAlive(token)).toBe(false);
  });
});

describe("boot focus — failed boot leaves focus at the document start", () => {
  it("focusComposerIfIdle declines when the boot errored (banner is the surface)", () => {
    const ta = document.createElement("textarea");
    ta.dataset.input = "draft";
    document.body.appendChild(ta);
    state.error = null;
    expect(focusComposerIfIdle()).toBe(true);
    expect(document.activeElement).toBe(ta);

    document.activeElement.blur();
    state.error = "Request failed";
    expect(focusComposerIfIdle()).toBe(false);
    expect(document.activeElement).not.toBe(ta);
    ta.remove();
    state.error = null;
  });
});
