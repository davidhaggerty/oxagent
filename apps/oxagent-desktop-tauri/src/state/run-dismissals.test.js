// Tests for the run-status banner's acknowledgment store: the run ids whose
// non-nominal banner the operator dismissed, persisted so a cold load of a
// thread doesn't resurrect a card they already read.

import { describe, it, expect, beforeEach } from "vitest";
import { dismissedRunIds, isRunDismissed, dismissRun } from "./run-dismissals.js";

beforeEach(() => {
  localStorage.removeItem("oxagent.dismissedRuns");
});

describe("run dismissals", () => {
  it("reads empty when nothing has been dismissed", () => {
    expect(dismissedRunIds()).toEqual([]);
    expect(isRunDismissed("run-1")).toBe(false);
  });

  it("remembers a dismissed run, newest first", () => {
    dismissRun("run-1");
    dismissRun("run-2");
    expect(dismissedRunIds()).toEqual(["run-2", "run-1"]);
    expect(isRunDismissed("run-1")).toBe(true);
    expect(isRunDismissed("run-3")).toBe(false);
  });

  it("de-duplicates a repeated dismissal instead of growing the list", () => {
    dismissRun("run-1");
    dismissRun("run-2");
    dismissRun("run-1");
    expect(dismissedRunIds()).toEqual(["run-1", "run-2"]);
  });

  it("ignores an empty id (client-side failures carry no run id)", () => {
    dismissRun(null);
    dismissRun(undefined);
    dismissRun("");
    expect(dismissedRunIds()).toEqual([]);
    expect(isRunDismissed("")).toBe(false);
    expect(isRunDismissed(null)).toBe(false);
  });

  it("caps the list — only a session's newest run can ever render again", () => {
    for (let i = 0; i < 60; i += 1) dismissRun(`run-${i}`);
    const ids = dismissedRunIds();
    expect(ids.length).toBe(50);
    expect(ids[0]).toBe("run-59");
  });

  it("treats an unreadable stored value as empty rather than throwing", () => {
    localStorage.setItem("oxagent.dismissedRuns", "not json");
    expect(dismissedRunIds()).toEqual([]);
    localStorage.setItem("oxagent.dismissedRuns", JSON.stringify({ a: 1 }));
    expect(dismissedRunIds()).toEqual([]);
    localStorage.setItem("oxagent.dismissedRuns", JSON.stringify(["run-1", 42, null]));
    expect(dismissedRunIds()).toEqual(["run-1"]);
  });
});
