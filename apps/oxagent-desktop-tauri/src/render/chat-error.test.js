// Tests for the inline provider-failure error card: the mapped message by
// category plus the one-click Providers… path for categories whose fix lives in
// provider config (auth / network / model / llm_error). A cold-start user
// blocked at first value (wrong key, unreachable endpoint) gets the fix path
// from the error itself, not a hunt through the gear menu. Transient
// (rate_limit / timeout) and run-level (max_iterations / interrupted)
// categories keep the plain Retry surface.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat, modal, invokeMock } from "../test/_harness.js";
import { streamError } from "../state.js";
import { renderChat, providersFixableCategory, runStatusBanner } from "./chat.js";
import "../actions.js"; // wire the data-action delegation so the button is live

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function errorCard(category, message = "boom") {
  state.streaming = { sessionId: "s1", status: "error", error: { message, category } };
  renderChat();
  return chat.querySelector(".error-message");
}

describe("providersFixableCategory", () => {
  it("names the categories whose fix lives in the Providers modal", () => {
    expect(providersFixableCategory("auth")).toBe(true);
    expect(providersFixableCategory("network")).toBe(true);
    expect(providersFixableCategory("model")).toBe(true);
    expect(providersFixableCategory("llm_error")).toBe(true);
  });

  it("excludes transient and run-level categories", () => {
    expect(providersFixableCategory("rate_limit")).toBe(false);
    expect(providersFixableCategory("timeout")).toBe(false);
    expect(providersFixableCategory("max_iterations")).toBe(false);
    expect(providersFixableCategory("interrupted")).toBe(false);
    expect(providersFixableCategory("unknown")).toBe(false);
  });
});

describe("inline provider-failure error card", () => {
  it("offers Providers… on an auth failure (the cold-start blocked path)", () => {
    const card = errorCard("auth");
    expect(card).not.toBeNull();
    expect(card.textContent).toContain("Authentication failed");
    const btn = card.querySelector('[data-action="providers"]');
    expect(btn).not.toBeNull();
    expect(btn.textContent).toContain("Providers");
  });

  it("offers Providers… on network, model, and llm_error failures", () => {
    for (const category of ["network", "model", "llm_error"]) {
      expect(errorCard(category).querySelector('[data-action="providers"]')).not.toBeNull();
    }
  });

  it("does NOT offer Providers… for transient or run-level categories", () => {
    for (const category of ["rate_limit", "timeout", "max_iterations", "interrupted", "unknown"]) {
      expect(errorCard(category).querySelector('[data-action="providers"]')).toBeNull();
    }
  });

  it("keeps Retry alongside Providers… on a fixable failure", () => {
    const card = errorCard("auth");
    expect(card.querySelector('[data-action="retry-stream"]')).not.toBeNull();
    expect(card.querySelector('[data-action="providers"]')).not.toBeNull();
  });

  it("clicking Providers… opens the provider modal", () => {
    errorCard("auth");
    const btn = chat.querySelector('.error-message [data-action="providers"]');
    btn.click();
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalContent .provider-list")).not.toBeNull();
  });
});

describe("unknown-category abort jargon mapping", () => {
  it("maps transport-abort messages to actionable copy (no internal jargon)", () => {
    const card = errorCard("unknown", "BodyStreamBuffer was aborted");
    expect(card.textContent).toContain("connection to the gateway dropped mid-run");
    expect(card.textContent).not.toContain("BodyStreamBuffer");
  });

  it("keeps genuine unknown messages verbatim", () => {
    const card = errorCard("unknown", "Workspace disk is full");
    expect(card.textContent).toContain("Workspace disk is full");
  });
});

describe("model-unavailable 404 halt copy", () => {
  // The parity-loop failure: a mid-run 404 whose body names a capability
  // filter. The run is over — the copy must read as a halt naming the fix,
  // not a transient blip inviting an identical retry.
  const FUNNEL_404 = 'LLM error: HTTP error: 404 Not Found: {"error":{"message":"No endpoints found that support image input","metadata":{"routing_funnel":[{"step":"Initial Endpoints","endpoint_count":1}],"failed_routing_step":"Filter by Image Support"}}}';

  it("names the halt and the identical-retry warning on a capability 404", () => {
    const card = errorCard("llm_error", FUNNEL_404);
    expect(card.textContent).toContain("Run halted — the model can't serve this turn");
    expect(card.textContent).toContain("retrying as-is fails identically");
    expect(card.textContent).not.toContain("routing_funnel");
  });

  it("names plain unavailability without the capability claim", () => {
    const card = errorCard("model", "LLM error: HTTP error: 404 Not Found: model not found");
    expect(card.textContent).toContain("Run halted — the model is unavailable on this profile (404)");
    expect(card.textContent).not.toContain("fails identically");
  });

  it("leaves non-404 llm_error copy untouched", () => {
    const card = errorCard("llm_error", "something provider-specific happened");
    expect(card.textContent).toContain("something provider-specific happened");
    expect(card.textContent).not.toContain("Run halted");
  });

  it("the durable cold-load banner carries the same halt copy", () => {
    state.lastRun = { run_id: "r1", status: "llm_error", error: FUNNEL_404 };
    const banner = runStatusBanner();
    expect(banner).toContain("Run halted — the model can't serve this turn");
    expect(banner).toContain("data-action=\"retry-stream\"");
  });
});

describe("durable client-side error card (Dismiss)", () => {
  // A stored client-side error (dropped stream / invoke rejection) survives
  // the history reload — streamError marks it durable and the card offers
  // Dismiss. Drive the real dropped path so the module store is populated
  // exactly as production would.
  async function produceDroppedError() {
    let resolveInvoke;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        globalThis.__auditChannel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      return Promise.resolve("{}");
    });
    const { streamSend, dismissStreamError } = await import("../state/streaming.js");
    dismissStreamError("s1"); // reset the module store
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    await vi.waitFor(() => expect(globalThis.__auditChannel).toBeTruthy());
    globalThis.__auditChannel.onmessage({
      type: "activity",
      payload: { sequence: 0, session_id: "s1", run_id: "r1", activity: { type: "content_delta", delta: "x", accumulated: "x" } },
    });
    resolveInvoke();
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming?.status).toBe("error"));
    // The history reload clears streaming — the stored error must persist.
    await vi.waitFor(() => expect(state.streaming).toBeNull());
  }

  it("renders a Dismiss button on a durable (stored) error and dismisses on click", async () => {
    await produceDroppedError();
    renderChat();
    const card = chat.querySelector(".error-message");
    expect(card).not.toBeNull();
    const btn = card.querySelector('[data-action="dismiss-stream-error"]');
    expect(btn).not.toBeNull();
    expect(btn.textContent).toContain("Dismiss");
    btn.click();
    // The action cleared the durable store and called requestRender(); the
    // render callback is wired in main.js, not in the test harness, so replay
    // the render here — production's callback does the same.
    expect(streamError()).toBeNull();
    renderChat();
    expect(chat.querySelector(".error-message")).toBeNull();
  });

  it("does NOT render Dismiss on a live (non-durable) error", () => {
    const card = errorCard("auth");
    expect(card.querySelector('[data-action="dismiss-stream-error"]')).toBeNull();
  });
});

describe("failed-run transcript line (e2e audit F7)", () => {
  // A failed run persists its terminal error as the assistant message body.
  // Rendered as ordinary markdown prose it read like model output — the audit
  // flagged the bare line as easy to miss. It must render as a styled failure
  // card; ordinary assistant prose must not.
  it("renders a provider-failure assistant message as a styled failure card", () => {
    state.history = [
      { role: "user", content: "hi", timestamp: "2026-08-22T19:00:00Z" },
      {
        role: "assistant",
        content: "LLM error: Stream read failed: error decoding response body",
        timestamp: "2026-08-22T19:00:05Z",
      },
    ];
    renderChat();
    const card = chat.querySelector(".message-content--failed");
    expect(card).not.toBeNull();
    expect(card.textContent).toContain("LLM error");
    expect(card.querySelector(".failed-glyph")).not.toBeNull();
  });

  it("does not style ordinary assistant prose", () => {
    state.history = [
      { role: "assistant", content: "Here is your answer: 42", timestamp: "2026-08-22T19:00:00Z" },
    ];
    renderChat();
    expect(chat.querySelector(".message-content--failed")).toBeNull();
  });
});

describe("message timestamp tooltip", () => {
  it("the hover title is a readable full instant, not the raw ISO", () => {
    state.history = [
      { role: "user", content: "hi", timestamp: "2026-08-01T15:04:05Z" },
      { role: "assistant", content: "yo", reasoning_content: "", timestamp: "2026-08-01T15:04:06Z" },
    ];
    renderChat();
    const time = chat.querySelector("article.message time.message-time");
    expect(time).not.toBeNull();
    const title = time.getAttribute("title");
    // Readable: month/day/year + time with seconds — never the raw ISO.
    expect(title).not.toBe("2026-08-01T15:04:05Z");
    expect(title).toMatch(/2026/);
    expect(title).toMatch(/:05/);
  });
});
