// Modal load-error retry contract: the archive modal
// (and the Context floating window's body) must keep their surface open with
// an in-place Retry button when their fetch fails, instead of closing +
// leaving a transient toast — a flaky gateway leaves a retryable state.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock, parse } from "../test/_harness.js";
import "../actions.js"; // wires the delegated click dispatch

function clickAction(name) {
  const btn = document.createElement("button");
  btn.dataset.action = name;
  document.body.appendChild(btn);
  btn.click();
  btn.remove();
}

function mockGateway(handler) {
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "gateway_request" && typeof opts?.path === "string") {
      const handled = handler(opts.path);
      if (handled !== undefined) return Promise.resolve(handled);
    }
    return Promise.resolve({ status: 200, body: "{}" });
  });
}

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.archivedSessions = [];
  state.floatWindows.context.open = false;
  if (modal.open) modal.close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("archive modal load-error retry", () => {
  it("keeps the modal open with Retry when the archive fetch fails", async () => {
    mockGateway((path) =>
      path.includes("archived")
        ? { status: 500, body: JSON.stringify({ error: "gateway hiccup" }) }
        : undefined
    );
    clickAction("show-archive");
    await vi.waitFor(() => {
      expect(modal.open).toBe(true);
      const text = document.querySelector("#modalContent").textContent;
      expect(text).toContain("Couldn't load archived threads");
      expect(text).toContain("gateway hiccup");
    });
    expect(document.querySelector('[data-action="show-archive"]')).not.toBeNull();
  });

  it("recovers via Retry once the gateway responds", async () => {
    let failing = true;
    mockGateway((path) => {
      if (!path.includes("archived")) return undefined;
      if (failing) {
        failing = false;
        return { status: 500, body: JSON.stringify({ error: "boom" }) };
      }
      return {
        status: 200,
        body: JSON.stringify({
          sessions: [
            { session_id: "a1", title: "Archived Thread", preview: "p", updated_at: "2026-08-01T00:00:00Z" },
          ],
        }),
      };
    });
    clickAction("show-archive");
    await vi.waitFor(() => expect(document.querySelector(".modal-load-error")).not.toBeNull());
    document.querySelector('[data-action="show-archive"]').click();
    await vi.waitFor(() => {
      expect(document.querySelector(".modal-load-error")).toBeNull();
      expect(document.querySelector("#modalContent").textContent).toContain("Archived Thread");
    });
  });
});

describe("context window load-error retry", () => {
  // The context surface is the floating window (render/context-window.js), so
  // the retryable-error contract translates from the old modal to the window
  // body: a failed fetch keeps the window open with an in-place Retry
  // (data-action="context-refresh") instead of closing + toasting.
  it("keeps the window open with Retry when the breakdown fetch fails", async () => {
    const { contextWindowBody } = await import("../render/context-window.js");
    mockGateway(() => ({ status: 500, body: JSON.stringify({ error: "context down" }) }));
    clickAction("toggle-context-popup");
    await vi.waitFor(() => {
      expect(state.floatWindows.context.open).toBe(true);
      const frag = parse(contextWindowBody());
      expect(frag.textContent).toContain("Couldn't load context");
      expect(frag.textContent).toContain("context down");
      expect(frag.querySelector('[data-action="context-refresh"]')).not.toBeNull();
    });
  });

  it("recovers via Retry once the gateway responds", async () => {
    const { contextWindowBody } = await import("../render/context-window.js");
    let failing = true;
    mockGateway((path) => {
      if (!path.includes("/context") && !path.includes("/stats")) return undefined;
      if (failing) {
        failing = false;
        return { status: 500, body: JSON.stringify({ error: "boom" }) };
      }
      return {
        status: 200,
        body: JSON.stringify({
          context: {
            total_estimated_tokens: 4200,
            recent_history: { estimated_tokens: 4200 },
          },
        }),
      };
    });
    clickAction("toggle-context-popup");
    await vi.waitFor(() =>
      expect(parse(contextWindowBody()).querySelector('[data-action="context-refresh"]')).not.toBeNull()
    );
    clickAction("context-refresh");
    await vi.waitFor(() => {
      const frag = parse(contextWindowBody());
      expect(frag.querySelector('[data-action="context-refresh"]')).toBeNull();
      expect(frag.textContent).toContain("Conversation");
    });
    // Close so the refresh interval doesn't outlive the test.
    const closeBtn = document.createElement("button");
    closeBtn.dataset.action = "float-window-close";
    closeBtn.dataset.window = "context";
    document.body.appendChild(closeBtn);
    closeBtn.click();
    closeBtn.remove();
  });
});
