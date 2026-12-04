// Submit-path round-trip tests for the skill create/edit form
// (data-form="skill"), the skill import form (data-form="skill-import"), and
// the scheduled-task create form (data-form="schedule-create") — closing the
// Per-form round-trip family started in. Each test walks the real
// modal DOM and the real delegated submit listener, pinning: the client-side
// skill-name rule, the create (POST) vs edit (PUT with locked original_name)
// switch, import's force checkbox → boolean, the trimmed schedule payload,
// and the whitespace guard (native `required` passes whitespace-only input).

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "./_harness.js";
import "../actions.js";
import { skillModal, skillImportModal } from "../render/modals-skills.js";
import { schedulesModal } from "../render/schedules.js";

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

describe("Skill form — create round-trip", () => {
  it("POSTs the full package body with parsed triggers and null optionals", async () => {
    stubGateway({ "/api/v1/skills": "{}" });
    skillModal();
    const form = document.querySelector('[data-form="skill"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="name"]').value = "review-skill";
    form.querySelector('[name="description"]').value = "Reviews diffs.";
    form.querySelector('[name="triggers"]').value = "review, pr ,";
    form.querySelector('[name="instructions"]').value = "## Review\nRead the diff first.";

    await submit(form);

    const posts = callsTo("/api/v1/skills", "POST");
    expect(posts).toHaveLength(1);
    expect(JSON.parse(posts[0][1].body)).toEqual({
      name: "review-skill",
      description: "Reviews diffs.",
      short_description: null,
      when_to_use: null,
      license: null,
      compatibility: null,
      triggers: ["review", "pr"],
      advertise: true,
      metadata: {},
      instructions: "## Review\nRead the diff first.",
    });
    expect(modal.open).toBe(false);
  });

  it("an invalid name is refused client-side with no request", async () => {
    stubGateway({ "/api/v1/skills": "{}" });
    skillModal();
    const form = document.querySelector('[data-form="skill"]');
    form.querySelector('[name="name"]').value = "Bad Name";
    form.querySelector('[name="description"]').value = "d";
    form.querySelector('[name="instructions"]').value = "i";

    await submit(form);

    expect(callsTo("/api/v1/skills", "POST")).toHaveLength(0);
    expect(modal.open).toBe(true);
  });

  it("edit mode PUTs to the original name with it locked", async () => {
    stubGateway({ "/api/v1/skills/old-skill": "{}" });
    skillModal({ name: "old-skill", description: "Old.", instructions: "Body." });
    const form = document.querySelector('[data-form="skill"]');
    expect(form.querySelector('[name="original_name"]').value).toBe("old-skill");
    expect(form.querySelector('[name="name"]').hasAttribute("readonly")).toBe(true);
    form.querySelector('[name="description"]').value = "New description.";

    await submit(form);

    const puts = callsTo("/api/v1/skills/old-skill", "PUT");
    expect(puts).toHaveLength(1);
    expect(JSON.parse(puts[0][1].body).name).toBe("old-skill");
    expect(JSON.parse(puts[0][1].body).description).toBe("New description.");
  });
});

describe("Skill import form — submit round-trip", () => {
  it("POSTs the trimmed path and the force checkbox as a boolean", async () => {
    stubGateway({ "/api/v1/skills/import": "{}" });
    skillImportModal();
    const form = document.querySelector('[data-form="skill-import"]');
    form.querySelector('[name="path"]').value = " /other/.agents/skills ";
    form.querySelector('[name="force"]').checked = true;

    await submit(form);

    const posts = callsTo("/api/v1/skills/import", "POST");
    expect(posts).toHaveLength(1);
    expect(JSON.parse(posts[0][1].body)).toEqual({ path: "/other/.agents/skills", force: true });
    expect(modal.open).toBe(false);
  });
});

describe("Schedule create form — submit round-trip", () => {
  it("POSTs the trimmed payload with the delivery default and re-renders the list", async () => {
    stubGateway({
      "/api/v1/sessions/sess-1/schedules": JSON.stringify({
        schedules: [{ id: "s-1", title: "Standup", schedule: "30 8 * * mon-fri", enabled: true }],
      }),
    });
    schedulesModal([], { sessionId: "sess-1" });
    const form = document.querySelector('[data-form="schedule-create"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="title"]').value = "  Standup  ";
    form.querySelector('[name="prompt"]').value = "Summarize open threads.";
    form.querySelector('[name="schedule"]').value = "30 8 * * mon-fri";

    await submit(form);

    const posts = callsTo("/api/v1/sessions/sess-1/schedules", "POST");
    expect(posts).toHaveLength(1);
    expect(JSON.parse(posts[0][1].body)).toEqual({
      title: "Standup",
      prompt: "Summarize open threads.",
      schedule: "30 8 * * mon-fri",
      delivery: "task",
    });
    // The response's list re-renders in place.
    expect(modal.open).toBe(true);
    expect(document.querySelector(".schedules-list").textContent).toContain("Standup");
  });

  it("whitespace-only fields warn instead of POSTing garbage cron", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/schedules": "{}" });
    schedulesModal([], { sessionId: "sess-1" });
    const form = document.querySelector('[data-form="schedule-create"]');
    form.querySelector('[name="title"]').value = "Standup";
    form.querySelector('[name="prompt"]').value = "Summarize.";
    form.querySelector('[name="schedule"]').value = "   ";

    await submit(form);

    expect(callsTo("/api/v1/sessions/sess-1/schedules", "POST")).toHaveLength(0);
  });
});
