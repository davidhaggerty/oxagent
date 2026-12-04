// One failure, ONE surface.
//
// A client-side send failure (dropped stream / unreachable gateway / hard
// invoke rejection) has no gateway run record behind it, so the durable error
// card owns it: it survives the history reload and carries the whole fix path
// (Retry, Providers…, Dismiss). The run-status banner used to MIRROR those
// failures as well, so one failed send raised two Retry+Dismiss pairs — and
// because only the banner's dismissal clears `state.lastRun`, dismissing the
// card left the banner standing. Probed before the fix: card 1 + banner 1,
// both at the failure and (when the reload doesn't land) durably.
//
// A provider-side failure is the mirror image and must keep working: the card
// is transient there, so the banner's mirror is the only durable surface.
// Collapsing it would silence a real run record — the trap this test guards.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { renderChat } from "./chat.js";

let channel = null;
let resolveInvoke = null;

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    // The post-run history reload fails — the gateway is gone, which is the
    // very situation a client-side failure reports. The live slice still
    // finalizes (the reload's own catch clears it), so what the operator is
    // left looking at is the durable state: the card, plus anything that
    // survived alongside it.
    if (cmd === "gateway_request") return Promise.reject(new Error("gateway unreachable"));
    return Promise.resolve("{}");
  });
  state.streaming = null;
  state.streams = {};
  state.sendingSessions = [];
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.composerMode = {};
  state.fleet = { selected_agent_id: null };
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  channel = null;
  resolveInvoke = null;
});

// Every surface that demands an operator decision about one failed send.
function surfaces() {
  return {
    card: chat.querySelectorAll(".error-message").length,
    banner: chat.querySelectorAll(".run-banner").length,
  };
}

// Drive a real send whose stream dies with an error EVENT (the shell's shape
// for an unreachable gateway / an aborted body), then paint what the operator
// is actually looking at.
async function failSendWith(category, message) {
  const { streamSend } = await import("../state/streaming.js");
  const sendPromise = streamSend("Words the operator sent");
  await vi.waitFor(() => expect(channel).not.toBeUndefined());
  channel.onmessage?.({ type: "error", message, category });
  resolveInvoke();
  await sendPromise;
  await vi.waitFor(() => expect(state.streaming).toBeNull());
  renderChat();
  return surfaces();
}

describe("one failure, one surface", () => {
  it("surfaces a dropped stream once — the durable card, not card + banner", async () => {
    const { card, banner } = await failSendWith("dropped", "BodyStreamBuffer was aborted");
    expect(card + banner).toBe(1);
    expect(banner).toBe(0);
    // The single surface keeps the whole fix path, and stays dismissible.
    expect(chat.querySelector('[data-action="retry-stream"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="dismiss-stream-error"]')).not.toBeNull();
  });

  it("surfaces an unreachable gateway once, keeping the Providers… path", async () => {
    const { card, banner } = await failSendWith("network", "Gateway returned 500");
    expect(card + banner).toBe(1);
    expect(card).toBe(1);
    // Collapsing the banner costs the operator no fix: the card carries the
    // one-click route into provider config too.
    expect(chat.querySelector('[data-action="providers"]')).not.toBeNull();
  });

  it("keeps the banner as the durable owner of a PROVIDER failure", async () => {
    // The card is transient for a provider failure (the gateway persisted the
    // run), so the banner's mirror is the only surface left standing — and it
    // must stay, or a real run record is silenced.
    const { card, banner } = await failSendWith("auth", "Invalid API key");
    expect(card).toBe(0);
    expect(banner).toBe(1);
    expect(chat.querySelector('[data-action="providers"]')).not.toBeNull();
  });

  it("retires the failure completely when the operator dismisses it", async () => {
    const { dismissStreamError } = await import("../state/streaming.js");
    await failSendWith("dropped", "BodyStreamBuffer was aborted");
    expect(surfaces().card).toBe(1);
    dismissStreamError("s1");
    renderChat();
    // Dismissal is a promise that this failure is handled: nothing may stand
    // in its place, and nothing may come back on the next paint.
    expect(surfaces().card).toBe(0);
    expect(surfaces().banner).toBe(0);
  });

  it("keeps a dismissed failure dismissed across a re-render and a thread switch", async () => {
    const { dismissStreamError } = await import("../state/streaming.js");
    await failSendWith("dropped", "BodyStreamBuffer was aborted");
    dismissStreamError("s1");
    state.selectedSessionId = "s1";
    renderChat();
    renderChat();
    expect(surfaces().card).toBe(0);
    expect(surfaces().banner).toBe(0);
  });
});