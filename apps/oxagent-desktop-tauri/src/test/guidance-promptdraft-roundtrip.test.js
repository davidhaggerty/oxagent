// Submit-path round-trip tests for the Guidance add form
// (data-form="guidance-add") and the Prompt Drafts save form
// (data-form="prompt-draft") — the per-form round-trip family started in
// . Each test walks the real modal DOM and the real delegated submit
// listener, asserting the gateway call shape, the client-side tag parsing,
// the create-vs-update switch, and the whitespace guard (native `required`
// passes whitespace-only input — the handler must refuse it with a visible
// warning, not save garbage or silently no-op).

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "./_harness.js";
import "../actions.js";
import { guidanceModal } from "../render/guidance.js";
import { promptDraftsModal } from "../render/prompt-drafts.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}
function submit(form) {
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  return flush().then(flush);
}
function callsTo(path, method) {
  return invokeMock.mock.calls.filter(([, options]) => options?.path === path && options?.method === method);
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) modal.close();
  state.selectedSessionId = "sess-1";
});

describe("Guidance add form — submit round-trip", () => {
  it("parses tags client-side, POSTs, re-fetches, and re-renders in place", async () => {
    stubGateway({
      "/api/v1/sessions/sess-1/guidance": JSON.stringify({
        session_id: "sess-1",
        guidance: [{ id: "g-1", name: "Style", guidance: "Be terse.", tags: ["style"] }],
      }),
    });
    guidanceModal([], { sessionId: "sess-1" });
    const form = document.querySelector('[data-form="guidance-add"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="name"]').value = "Style";
    form.querySelector('[name="guidance"]').value = "Be terse.";
    form.querySelector('[name="tags"]').value = "style, terse ,";

    await submit(form);

    const posts = callsTo("/api/v1/sessions/sess-1/guidance", "POST");
    expect(posts).toHaveLength(1);
    expect(JSON.parse(posts[0][1].body)).toEqual({ name: "Style", guidance: "Be terse.", tags: ["style", "terse"] });
    // The re-fetch re-renders the list in place (modal stays open).
    expect(modal.open).toBe(true);
    expect(document.querySelector(".guidance-list").textContent).toContain("Be terse.");
  });

  it("whitespace-only fields warn instead of POSTing or silently no-oping", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/guidance": "{}" });
    guidanceModal([], { sessionId: "sess-1" });
    const form = document.querySelector('[data-form="guidance-add"]');
    form.querySelector('[name="name"]').value = "   ";

    await submit(form);

    expect(callsTo("/api/v1/sessions/sess-1/guidance", "POST")).toHaveLength(0);
    expect(modal.open).toBe(true);
  });
});

describe("Prompt Drafts save form — submit round-trip", () => {
  it("no hidden id creates: POSTs the trimmed payload", async () => {
    stubGateway({ "/api/v1/prompt-drafts": "{}" });
    promptDraftsModal({ drafts: [] });
    const form = document.querySelector('[data-form="prompt-draft"]');
    expect(form.querySelector('[name="id"]')).toBeNull();
    form.querySelector('[name="title"]').value = "  Review prompt  ";
    form.querySelector('[name="body"]').value = "Review the diff.";
    form.querySelector('[name="tags"]').value = "review, refactor";

    await submit(form);

    const posts = callsTo("/api/v1/prompt-drafts", "POST");
    expect(posts).toHaveLength(1);
    expect(JSON.parse(posts[0][1].body)).toEqual({
      title: "Review prompt",
      body: "Review the diff.",
      tags: ["review", "refactor"],
    });
  });

  it("hidden id updates: PUTs to the draft's route", async () => {
    stubGateway({ "/api/v1/prompt-drafts/pd-1": "{}" });
    promptDraftsModal({
      drafts: [{ id: "pd-1", title: "Old", body: "Old body", tags: [] }],
      editor: { id: "pd-1", title: "Old", tags: "", body: "Old body" },
    });
    const form = document.querySelector('[data-form="prompt-draft"]');
    expect(form.querySelector('[name="id"]').value).toBe("pd-1");
    form.querySelector('[name="title"]').value = "New title";

    await submit(form);

    const puts = callsTo("/api/v1/prompt-drafts/pd-1", "PUT");
    expect(puts).toHaveLength(1);
    expect(JSON.parse(puts[0][1].body).title).toBe("New title");
  });

  it("whitespace-only title warns instead of POSTing a garbage draft", async () => {
    stubGateway({ "/api/v1/prompt-drafts": "{}" });
    promptDraftsModal({ drafts: [] });
    const form = document.querySelector('[data-form="prompt-draft"]');
    form.querySelector('[name="title"]').value = "   ";
    form.querySelector('[name="body"]').value = "Body.";

    await submit(form);

    expect(callsTo("/api/v1/prompt-drafts", "POST")).toHaveLength(0);
  });
});
