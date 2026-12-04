// Transcript attachment-chip contract: a persisted
// message's attachment chips show only the basename (so a long path doesn't
// blow up the bubble), but the FULL path/name must be reachable — it rides on
// the chip's title so hover (and the native tooltip) discloses where the file
// actually lives, matching the composer tile which shows the path inline.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-v4-flash" };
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

function chipsFor(message) {
  state.history = [message];
  renderChat();
  return [...chat.querySelectorAll(".message-attachments span")];
}

describe("bubble model label", () => {
  function modelSpanFor(message) {
    state.history = [message];
    renderChat();
    return chat.querySelector(".message-model");
  }

  it("carries the full model id in the title (truncation family)", () => {
    const span = modelSpanFor({ role: "assistant", content: "hi", model: "deepseek-v4-flash-0731-fp8-instruct" });
    expect(span).not.toBeNull();
    expect(span.textContent).toBe("deepseek-v4-flash-0731-fp8-instruct");
    expect(span.getAttribute("title")).toBe("deepseek-v4-flash-0731-fp8-instruct");
  });

  it("renders no model label for user messages", () => {
    expect(modelSpanFor({ role: "user", content: "hi" })).toBeNull();
  });
});

describe("transcript attachment chips", () => {
  it("show the basename but carry the full path in the title", () => {
    const chips = chipsFor({
      role: "user",
      content: "see attached",
      attachments: ["/repo/src/lib/deep/util.rs"],
    });
    expect(chips).toHaveLength(1);
    expect(chips[0].textContent).toBe("util.rs");
    expect(chips[0].getAttribute("title")).toBe("/repo/src/lib/deep/util.rs");
  });

  it("prefer the attachment name over the path when both exist", () => {
    const chips = chipsFor({
      role: "user",
      content: "see attached",
      attachments: [{ name: "report.pdf", path: "/workspace/generated/report.pdf" }],
    });
    expect(chips[0].textContent).toBe("report.pdf");
    expect(chips[0].getAttribute("title")).toBe("report.pdf");
  });

  it("render no chips when the message has no attachments", () => {
    const chips = chipsFor({ role: "user", content: "plain" });
    expect(chips).toHaveLength(0);
  });
});

describe("composer attachment tiles", () => {
  it("discloses the full path in the tile title (truncation family)", () => {
    state.attachments = ["/repo/src/lib/deep/util.rs"];
    renderChat();
    const tile = chat.querySelector(".attachment-tile");
    expect(tile).not.toBeNull();
    // The tile truncates both lines (#491 family) — the full path must stay
    // reachable on hover, matching the transcript chips.
    expect(tile.getAttribute("title")).toBe("/repo/src/lib/deep/util.rs");
    expect(tile.querySelector("strong").textContent).toBe("util.rs");
    expect(tile.querySelector("small").textContent).toBe("/repo/src/lib/deep/util.rs");
  });

  it("renders no tiles without attachments", () => {
    renderChat();
    expect(chat.querySelector(".attachment-tile")).toBeNull();
  });
});

describe("queued-message attachment disclosure", () => {
  function chipLabelFor(items) {
    state.messageQueue = { s1: items };
    renderChat();
    return chat.querySelector(".queued-chip")?.textContent ?? "";
  }

  beforeEach(() => {
    state.messageQueue = {};
  });

  it("names the file count of an attachment-only queue entry", () => {
    const label = chipLabelFor([
      { id: "q1", message: "", attachments: ["/repo/src/lib/util.rs", "notes.pdf"], kind: "queued" },
    ]);
    expect(label).toContain("2 files");
    expect(label).toContain("runs next turn");
  });

  it("singular form for one attachment", () => {
    const label = chipLabelFor([
      { id: "q3", message: "", attachments: ["/repo/out.png"], kind: "queued" },
    ]);
    expect(label).toContain("1 file");
  });

  it("announces the queued state through a live region", () => {
    state.messageQueue = { s1: [{ id: "q1", message: "first", attachments: [], kind: "queued" }] };
    renderChat();
    const chip = chat.querySelector(".queued-chip");
    expect(chip.getAttribute("role")).toBe("status");
    expect(chip.getAttribute("aria-live")).toBe("polite");
    expect(chip.getAttribute("aria-label")).toBe("Message queued for the next turn");
  });

  it("the queued words stay reachable in full — the box holds them", () => {
    const longMessage = "A queued message that is far too long for the composer row's preview line — the tail must stay reachable before send";
    state.drafts.s1 = longMessage;
    state.messageQueue = { s1: [{ id: "q1", message: longMessage, attachments: [], kind: "queued" }] };
    renderChat();
    expect(chat.querySelector('textarea[data-input="draft"]').value).toBe(longMessage);
  });
});
