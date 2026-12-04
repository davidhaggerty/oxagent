// F-VIS-13: the floating run-status card must start below the chat header,
// not over it (a plain `top: var(--space-4)` clipped the session title and
// swallowed clicks on the Canvas toggle at 1120).

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "./state.js";
import { syncRunBannerOffset, runBannerVisible, resetRunBannerOffsetForTest } from "./run-banner-offset.js";

// The card is absolute against .chat-workspace, whose top edge sits above the
// header (the grid's first row is the banner/error row). The stub mirrors the
// live geometry: workspace top 0, header 34 → 122, so the offset is 122 + gap.
function buildWorkspace({ workspaceTop = 0, headerTop = 34, headerHeight = 88 } = {}) {
  document.body.innerHTML = `
    <div class="chat-workspace">
      <div class="chat-header"><h2 class="chat-title">A long session title</h2></div>
      <div class="run-banner"><span class="run-banner__message">boom</span></div>
      <section id="transcript"></section>
    </div>`;
  const workspace = document.querySelector(".chat-workspace");
  const header = document.querySelector(".chat-header");
  workspace.getBoundingClientRect = () => ({ x: 300, y: workspaceTop, width: 1140, height: 861, top: workspaceTop, bottom: workspaceTop + 861, left: 300, right: 1440 });
  header.getBoundingClientRect = () => ({ x: 324, y: headerTop, width: 1092, height: headerHeight, top: headerTop, bottom: headerTop + headerHeight, left: 324, right: 1416 });
  return { workspace, header };
}

describe("run-banner offset", () => {
  beforeEach(() => {
    resetRunBannerOffsetForTest();
    document.body.innerHTML = "";
  });
  afterEach(() => {
    resetRunBannerOffsetForTest();
    document.body.innerHTML = "";
  });

  it("offsets the card by the header's bottom edge plus the row gap", () => {
    const { workspace } = buildWorkspace();
    syncRunBannerOffset();
    expect(workspace.style.getPropertyValue("--run-banner-top")).toBe("130px");
  });

  it("follows a shorter (folded) header instead of hardcoding a number", () => {
    const { workspace } = buildWorkspace({ headerTop: 12, headerHeight: 52 });
    syncRunBannerOffset();
    expect(workspace.style.getPropertyValue("--run-banner-top")).toBe("72px");
  });

  it("tracks a workspace that does not start at the viewport top", () => {
    const { workspace } = buildWorkspace({ workspaceTop: 40, headerTop: 74, headerHeight: 88 });
    syncRunBannerOffset();
    // 74 + 88 - 40 = 122 → +8 gap
    expect(workspace.style.getPropertyValue("--run-banner-top")).toBe("130px");
  });

  it("falls back to the gap while the header is unmeasurable (hidden/detached)", () => {
    const { workspace } = buildWorkspace({ headerTop: 0, headerHeight: 0 });
    syncRunBannerOffset();
    expect(workspace.style.getPropertyValue("--run-banner-top")).toBe("8px");
  });

  it("clears the variable when there is no header to measure", () => {
    const { workspace } = buildWorkspace();
    syncRunBannerOffset();
    document.querySelector(".chat-header").remove();
    syncRunBannerOffset();
    expect(workspace.style.getPropertyValue("--run-banner-top")).toBe("");
  });

  it("reports the card as visible only for a non-nominal last run", () => {
    expect(runBannerVisible({ lastRun: null })).toBe(false);
    expect(runBannerVisible({ lastRun: { status: "completed" } })).toBe(false);
    expect(runBannerVisible({ lastRun: { status: "cancelled" } })).toBe(false);
    expect(runBannerVisible({ lastRun: { status: "llm_error" } })).toBe(true);
    expect(runBannerVisible({ lastRun: { status: "interrupted" } })).toBe(true);
    expect(runBannerVisible({ lastRun: { status: "max_iterations" } })).toBe(true);
  });

  it("is a no-op without a chat workspace on screen", () => {
    expect(() => syncRunBannerOffset()).not.toThrow();
  });
});
