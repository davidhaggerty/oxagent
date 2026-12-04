// Skills-overlay navigation memory: the
// benchmark drill-ins remember the tab they were opened from so Back restores
// it; the Skills overlay now joins that contract. Opening "Agent Skills…"
// from the gear while on Benchmarks must return you there on Back, and the
// back button's label must name the destination, not the forced Chat parent.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./_harness.js";
import { showSkillsView, exitDetailView, backLabel } from "../state.js";
import { renderChat } from "../render.js";

beforeEach(() => {
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.detailReturnTab = null;
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.info = { workspace: "/tmp/project" };
  state.skillsError = null;
  state.skills = [];
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("skills overlay return-tab memory", () => {
  it("remembers the origin tab and Back restores it", () => {
    state.centerTab = "benchmarks";
    showSkillsView();
    expect(state.viewMode).toBe("skills");
    expect(state.centerTab).toBe("chat"); // forced parent
    expect(state.detailReturnTab).toBe("benchmarks");
    exitDetailView();
    expect(state.viewMode).toBe("chat");
    expect(state.centerTab).toBe("benchmarks");
  });

  it("labels the back button with the destination, not the forced parent", () => {
    state.centerTab = "benchmarks";
    showSkillsView();
    renderChat();
    const btn = document.querySelector('[data-action="back-to-chat"]');
    expect(btn).not.toBeNull();
    expect(btn.textContent).toContain("Back to Benchmarks");
    expect(btn.textContent).not.toContain("Back to Chat");
  });

  it("keeps the plain Chat label when opened from Chat", () => {
    state.centerTab = "chat";
    showSkillsView();
    renderChat();
    const btn = document.querySelector('[data-action="back-to-chat"]');
    expect(btn.textContent).toContain("Back to Chat");
  });
});
