import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, modal, state } from "../test/_harness.js";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(null);
  state.error = null;
  if (modal.open) modal.close();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("skill form submit advertise field", () => {
  // formData() omits unchecked checkboxes entirely, so an edit of an
  // unadvertised skill must send `advertise: false` explicitly — relying on
  // the gateway's default would silently re-advertise the skill on every
  // unrelated edit.
  it("an unchecked advertise checkbox submits advertise: false", async () => {
    const { submits } = await import("./skills.js");
    invokesSettle();

    submits.skill({
      data: {
        name: "quiet-skill",
        description: "Quiet skill.",
        instructions: "Body.",
        // checked boxes appear as "on"; absent = unchecked
      },
    });
    await settle();

    const put = lastSkillWrite();
    expect(put.method).toBe("POST");
    expect(put.body.advertise).toBe(false);
  });

  it("a checked advertise checkbox submits advertise: true", async () => {
    const { submits } = await import("./skills.js");
    invokesSettle();

    submits.skill({
      data: {
        name: "loud-skill",
        description: "Loud skill.",
        instructions: "Body.",
        advertise: "on",
      },
    });
    await settle();

    const put = lastSkillWrite();
    expect(put.body.advertise).toBe(true);
  });
});

function invokesSettle() {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ ok: true }) });
}

function settle() {
  return new Promise((resolve) => setTimeout(resolve, 50));
}

function lastSkillWrite() {
  const writes = invokeMock.mock.calls
    .filter(([cmd, args]) => cmd === "gateway_request" && String(args?.path || "").startsWith("/api/v1/skills") && args?.method !== "GET")
    .map(([, args]) => ({ method: args.method || "POST", body: JSON.parse(args.body) }));
  expect(writes.length).toBeGreaterThan(0);
  return writes[writes.length - 1];
}
