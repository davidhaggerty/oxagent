// Footer workspace-line tests: the line must answer "where
// will my files land" for the thread the user is looking at — the selected
// session's project root — not the gateway's config default workspace. The
// config default shows only when nothing is selected.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderFooter } from "./footer.js";

const footer = document.querySelector("#appFooter");

beforeEach(() => {
  state.info = { version: "0.3.550", workspace: "/opt/oxagent/.workspaces" };
  state.sessions = [];
  state.selectedSessionId = null;
  state.error = null;
});

describe("footer workspace line", () => {
  it("shows the selected session's project root, not the config default", () => {
    state.sessions = [
      { session_id: "s1", title: "sample-app", project_root: "/Users/me/Developer/sample-app" },
    ];
    state.selectedSessionId = "s1";
    renderFooter();
    expect(footer.textContent).toContain("/Users/me/Developer/sample-app");
    expect(footer.textContent).not.toContain("/opt/oxagent/.workspaces");
  });

  it("falls back to the config workspace when no thread is selected", () => {
    renderFooter();
    expect(footer.textContent).toContain("/opt/oxagent/.workspaces");
  });

  it("falls back to the config workspace when the session has no project root", () => {
    state.sessions = [{ session_id: "s1", title: "T", project_root: "" }];
    state.selectedSessionId = "s1";
    renderFooter();
    expect(footer.textContent).toContain("/opt/oxagent/.workspaces");
  });
});
