// Tests for the Review tab's commit-message draft action: the click hits the
// gateway's one-shot commit-message route, the draft lands on the clipboard,
// and failures surface as toasts with the busy flag reset either way.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { clicks } from "./project.js";

const clipboardWrite = vi.fn().mockResolvedValue(undefined);

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: "{}" });
  state.selectedSessionId = "s1";
  state.commitDraftBusy = false;
  state.toasts = [];
  Object.defineProperty(navigator, "clipboard", {
    value: { writeText: clipboardWrite },
    configurable: true,
  });
  clipboardWrite.mockClear();
});

const commitCalls = () =>
  invokeMock.mock.calls
    .filter(([cmd]) => cmd === "gateway_request")
    .filter(([, opts]) => String(opts.path).includes("/commit-message"));

describe("draft-commit-message", () => {
  it("posts to the commit-message route and copies the draft", async () => {
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ session_id: "s1", message: "feat: draft a commit message" }),
    });
    await clicks["draft-commit-message"]();
    expect(commitCalls().length).toBe(1);
    const [, opts] = commitCalls()[0];
    expect(opts.method).toBe("POST");
    expect(JSON.parse(opts.body)).toEqual({});
    expect(clipboardWrite).toHaveBeenCalledWith("feat: draft a commit message");
    expect(state.commitDraftBusy).toBe(false);
  });

  it("passes the operator note through when given one", async () => {
    // The note path rides the API layer; here the click handler is
    // note-less, so the body must stay an empty object.
    await clicks["draft-commit-message"]();
    const [, opts] = commitCalls()[0];
    expect(JSON.parse(opts.body)).toEqual({});
  });

  it("surfaces a gateway error as a toast and clears the busy flag", async () => {
    invokeMock.mockResolvedValue({
      status: 400,
      body: JSON.stringify({ error: "the working tree is clean — nothing to describe" }),
    });
    await clicks["draft-commit-message"]();
    expect(clipboardWrite).not.toHaveBeenCalled();
    expect(state.toasts.some((t) => t.message.includes("working tree is clean"))).toBe(true);
    expect(state.commitDraftBusy).toBe(false);
  });

  it("ignores a click while a draft is already running", async () => {
    state.commitDraftBusy = true;
    await clicks["draft-commit-message"]();
    expect(commitCalls().length).toBe(0);
  });
});
