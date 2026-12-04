// Mini composer ("Draft with AI") contract: the prose description round-trips
// to the authoring-draft route, the returned definition lands in the form for
// review (task rows replaced, typed identity preserved), and every exit keeps
// the form intact. The draft never persists here — it rides the normal save.

import { describe, it, expect, beforeEach } from "vitest";
import { modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { benchmarkModal, closeModal, applyDraftToForm } from "../render.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        const result = routes[fragment];
        return Promise.resolve(typeof result === "string" ? result : JSON.stringify(result));
      }
    }
    return Promise.resolve("{}");
  });
}

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

const DRAFT = {
  benchmark: {
    benchmark_id: "ai-draft-py-suite",
    name: "Py Suite",
    description: "Measures coding.",
    version: 1,
    tasks: [
      {
        task_id: "ai-draft-py-suite:fix_test",
        benchmark_id: "ai-draft-py-suite",
        ordinal: 1,
        name: "fix_test",
        prompt: "Make the failing test pass.",
        scoring_rules: { requires_verification: true },
        verification_commands: ["uv run pytest -q"],
      },
    ],
  },
};

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
});

describe("applyDraftToForm", () => {
  it("replaces the task rows with the draft and fills empty identity fields", () => {
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    applyDraftToForm(form, DRAFT.benchmark);
    expect(form.querySelector('[name="name"]').value).toBe("Py Suite");
    expect(form.querySelector('[name="description"]').value).toBe("Measures coding.");
    const prompts = form.querySelectorAll('[name="task-prompt"]');
    expect(prompts.length).toBe(1);
    expect(prompts[0].value).toBe("Make the failing test pass.");
    // The drafted verifier config rides the visible fields. The scoring
    // select asserts the `selected` attribute: happy-dom's option-selection
    // reset disagrees with real engines on `select.value` defaults.
    const verifyRow = form.querySelector(".verify-command-rule");
    expect(verifyRow.querySelector('[name="task-verify-program"]').value).toBe("uv");
    expect(verifyRow.querySelector('[name="task-verify-args"]').value).toBe("run pytest -q");
    expect(
      form.querySelector('[name="task-scoring"] option[value="requires_verification"]').hasAttribute("selected"),
    ).toBe(true);
  });

  it("never clobbers hand-typed identity fields", () => {
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    form.querySelector('[name="name"]').value = "Hand Named";
    form.querySelector('[name="description"]').value = "Hand described.";
    applyDraftToForm(form, DRAFT.benchmark);
    expect(form.querySelector('[name="name"]').value).toBe("Hand Named");
    expect(form.querySelector('[name="description"]').value).toBe("Hand described.");
    // The tasks still get replaced — that's what the operator asked for.
    expect(form.querySelectorAll('[name="task-prompt"]').length).toBe(1);
  });
});

describe("the Draft suite action", () => {
  it("round-trips the description through the authoring-draft route and applies the result", async () => {
    stubGateway({ "/api/v1/benchmark-authoring/draft": { benchmark: DRAFT.benchmark } });
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    form.querySelector('[name="draft-description"]').value = "A Python coding suite.";
    form.querySelector('[data-action="draft-benchmark"]').click();
    await flush();
    await flush();
    const call = invokeMock.mock.calls.find(([, options]) =>
      options?.path?.includes("/api/v1/benchmark-authoring/draft"));
    expect(call).toBeTruthy();
    expect(call[1].method).toBe("POST");
    expect(JSON.parse(call[1].body)).toEqual({ description: "A Python coding suite." });
    expect(form.querySelector('[name="task-prompt"]').value).toBe("Make the failing test pass.");
    expect(form.querySelector("[data-draft-status]").textContent).toContain("Draft applied");
  });

  it("an empty description warns and never calls the route", async () => {
    stubGateway({});
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    form.querySelector('[data-action="draft-benchmark"]').click();
    await flush();
    expect(invokeMock.mock.calls.some(([, options]) =>
      options?.path?.includes("/api/v1/benchmark-authoring/draft"))).toBe(false);
  });

  it("a failed draft surfaces the reason and leaves the form usable", async () => {
    invokeMock.mockImplementation((cmd, options) => {
      if (options?.path?.includes("/api/v1/benchmark-authoring/draft")) {
        return Promise.resolve({ status: 422, body: JSON.stringify({ error: "could not read a benchmark draft" }) });
      }
      return Promise.resolve("{}");
    });
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    form.querySelector('[name="draft-description"]').value = "Something.";
    form.querySelector('[data-action="draft-benchmark"]').click();
    await flush();
    await flush();
    const status = form.querySelector("[data-draft-status]").textContent;
    expect(status).toContain("Draft failed");
    // The button recovers for a retry and no task rows were touched.
    expect(form.querySelector('[data-action="draft-benchmark"]').disabled).toBe(false);
    expect(form.querySelector('[name="task-prompt"]').value).toBe("");
  });
});
