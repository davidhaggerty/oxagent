// Tests for the operator consult modal (render/consults.js) — the desktop
// sibling of `oxagent sessions consults` and the `/consult` slash read. The
// modal lists the session's Big-Brain reach-ups (status, profile, model, cost,
// when, answer) newest first, mirroring the CLI printer's vocabulary. These
// tests pin the render + the honest-state contracts (answer in full, error
// inline, muted non-error statuses).

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { consultsModal } from "./consults.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

/// A realistic consult projection: two completed reach-ups (newest first) and
/// one failed. Mirrors `ConsultRunSummary` (shared/src/consult.rs).
function sampleConsults() {
  return [
    {
      run_id: "run-c2",
      session_id: "child-2",
      status: "completed",
      started_at: "2026-08-13T15:30:00Z",
      finished_at: "2026-08-13T15:31:00Z",
      model: "deepseek-v4",
      selected_agent: "deepseek-v4",
      prompt_tokens: 1200,
      completion_tokens: 300,
      total_tokens: 1500,
      final_response: "Use jittered exponential backoff with a 5s ceiling.",
    },
    {
      run_id: "run-c1",
      session_id: "child-1",
      status: "max_iterations",
      started_at: "2026-08-13T14:00:00Z",
      model: "glm-4.7",
      selected_agent: "glm-4.7",
      prompt_tokens: 3000,
      completion_tokens: 1200,
      total_tokens: 4200,
      final_response: null,
    },
    {
      run_id: "run-c0",
      session_id: "child-0",
      status: "failed",
      started_at: "2026-08-13T13:00:00Z",
      model: "deepseek-v4",
      selected_agent: "deepseek-v4",
      prompt_tokens: 100,
      completion_tokens: 0,
      total_tokens: 100,
      error: "provider timed out after 600s",
      final_response: null,
    },
  ];
}

describe("consultsModal — the operator consult list", () => {
  it("opens and lists one row per consult with profile, cost, and answer", () => {
    consultsModal(sampleConsults());
    expect(modal.open).toBe(true);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("Consults");
    const rows = body.querySelectorAll(".consult-row");
    expect(rows.length).toBe(3);
    // Newest first: the completed answer is the first row.
    expect(rows[0].textContent).toContain("Big Brain deepseek-v4");
    expect(rows[0].textContent).toContain("Use jittered exponential backoff");
    // Cost in the CLI's vocabulary (formatTokens: 1500 → "1.5k").
    expect(rows[0].textContent).toContain("1.5k tokens");
  });

  it("colors the status pill honestly: completed good, failed bad, capped muted", () => {
    consultsModal(sampleConsults());
    const pills = [...document.querySelectorAll(".consult-row .pill")];
    expect(pills[0].textContent).toBe("completed");
    expect(pills[0].classList.contains("good")).toBe(true);
    // max_iterations is terminal-but-not-error: muted, not painted healthy.
    expect(pills[1].textContent).toBe("max_iterations");
    expect(pills[1].classList.contains("good")).toBe(false);
    expect(pills[1].classList.contains("bad")).toBe(false);
    expect(pills[2].textContent).toBe("failed");
    expect(pills[2].classList.contains("bad")).toBe(true);
  });

  it("renders a failed consult's error inline — never a silent red pill", () => {
    consultsModal(sampleConsults());
    const body = document.querySelector("#modalContent");
    const error = body.querySelector(".consult-error");
    expect(error).not.toBeNull();
    expect(error.textContent).toContain("provider timed out after 600s");
  });

  it("renders the answer in full with the full instant on hover", () => {
    consultsModal(sampleConsults());
    const when = document.querySelector(".consult-when");
    expect(when).not.toBeNull();
    const title = when.getAttribute("title");
    expect(title).toMatch(/2026/);
    expect(title).toMatch(/Aug 13/);
    expect(title).toMatch(/:\d\d/); // seconds present
    expect(title).not.toContain("T15:30:00Z"); // never the raw ISO string
  });

  it("shows the calm zero-state when the session has never consulted", () => {
    consultsModal([]);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("No consults in this session yet.");
    // The subtitle explains what the surface is for (the #519 family).
    expect(body.textContent).toContain("Big Brain");
  });

  it("renders the live per-turn budget footer when the turn is capped", () => {
    consultsModal(sampleConsults(), { turnBudget: { used: 2, max: 8, remaining: 6 } });
    const body = document.querySelector("#modalContent");
    // Mirrors the CLI printer's wording verbatim.
    expect(body.textContent).toContain("[consult budget: 2/8 used this turn, 6 remaining]");
  });

  it("omits the budget footer when the turn is uncapped", () => {
    consultsModal(sampleConsults(), { turnBudget: null });
    expect(document.querySelector(".consults-foot")).toBeNull();
  });

  it("escapes answer text so model output never injects markup", () => {
    consultsModal([{
      run_id: "r1",
      session_id: "s1",
      status: "completed",
      started_at: "2026-08-13T10:00:00Z",
      model: "m",
      selected_agent: "m",
      prompt_tokens: 0,
      completion_tokens: 0,
      total_tokens: 0,
      final_response: "<script>alert(1)</script> & <b>bold</b>",
    }]);
    const body = document.querySelector("#modalContent");
    const answer = body.querySelector(".consult-answer");
    expect(answer.querySelector("script")).toBeNull();
    expect(answer.querySelector("b")).toBeNull();
    expect(answer.textContent).toContain("<script>alert(1)</script>");
  });
});
