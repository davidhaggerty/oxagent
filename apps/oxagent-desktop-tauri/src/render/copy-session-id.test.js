// Tests for the Copy Session ID overflow action: copies the session id to
// the clipboard with a confirmation toast, and surfaces failure honestly.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, parse } from "../test/_harness.js";
import { clicks } from "../actions/sessions.js";
import { sessionIdChip, chatHeader } from "../render/chat.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
});

describe("copy-session-id", () => {
  it("copies the session id and toasts success", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await clicks["copy-session-id"]({ target: { dataset: {} } });
    expect(writeText).toHaveBeenCalledWith("s1");
    expect(state.toasts.some((t) => String(t.message || "").includes("Session ID copied"))).toBe(true);
  });

  it("prefers the menu item's dataset session when present", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await clicks["copy-session-id"]({ target: { dataset: { session: "s-other" } } });
    expect(writeText).toHaveBeenCalledWith("s-other");
  });
});

describe("session-id chip (the obvious header affordance)", () => {
  const id = "23fc1310-edbe-423f-ae8a-443cbc21da96";

  it("the chip is a copy-session-id button carrying the FULL id on data-session", () => {
    const chip = parse(sessionIdChip({ session_id: id })).querySelector("button.session-id-chip");
    expect(chip, "chip button missing").not.toBeNull();
    expect(chip.dataset.action).toBe("copy-session-id");
    expect(chip.dataset.session).toBe(id);
    expect(chip.getAttribute("aria-label")).toBe(`Copy session ID ${id}`);
  });

  it("display truncates; what the click copies never does", () => {
    const chip = parse(sessionIdChip({ session_id: id })).querySelector("button.session-id-chip");
    expect(chip.textContent).toContain(id.slice(0, 8));
    expect(chip.textContent).not.toContain(id.slice(8, 16));
  });

  it("renders nothing without a session", () => {
    expect(sessionIdChip({})).toBe("");
    expect(sessionIdChip(null)).toBe("");
  });

  it("rides the chat header's title row", () => {
    state.sessions = [{ session_id: id, title: "T" }];
    const header = parse(chatHeader(state.sessions[0]));
    const chip = header.querySelector(".chat-title-row .session-id-chip");
    expect(chip, "header chip missing").not.toBeNull();
    expect(chip.dataset.session).toBe(id);
  });
});
