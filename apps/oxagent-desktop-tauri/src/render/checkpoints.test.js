// Tests for the operator checkpoint modal (render/checkpoints.js) — the desktop
// sibling of `oxagent sessions checkpoints` / `checkpoint-restore`. The modal
// lists the workspace's shadow-git snapshots (hash + reason, newest first) and
// renders a destructive Restore action per row that confirms first (the confirm
// wiring itself lives in actions/sessions.js; these tests pin the render).

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { checkpointsModal } from "./checkpoints.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

/// A realistic checkpoint list: two auto-checkpoints (newest first) plus the
/// baseline root commit (always last). Mirrors `CheckpointEntry { hash, subject }`.
function sampleEntries() {
  return [
    { hash: "c".repeat(40), subject: "auto: before apply_patch" },
    { hash: "b".repeat(40), subject: "auto: before workspace_patch" },
    { hash: "a".repeat(40), subject: "oxagent checkpoint root" },
  ];
}

describe("checkpointsModal — the operator checkpoint list", () => {
  it("opens and lists one row per entry with hash + subject", () => {
    const entries = sampleEntries();
    checkpointsModal(entries);
    expect(modal.open).toBe(true);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("Workspace Checkpoints");
    const rows = body.querySelectorAll(".checkpoint-row");
    expect(rows.length).toBe(3);
    // The hash is shown truncated to 12 chars (the readable prefix).
    expect(body.querySelector(".checkpoint-hash").textContent).toBe("c".repeat(12));
    expect(body.textContent).toContain("auto: before apply_patch");
  });

  it("marks the last entry as the baseline", () => {
    checkpointsModal(sampleEntries());
    const labels = [...document.querySelectorAll(".checkpoint-label")].map((el) => el.textContent);
    // Newest-first ordering: #2, #1, then baseline.
    expect(labels).toEqual(["#2", "#1", "baseline"]);
  });

  it("every row has a Restore button carrying the full hash for the action", () => {
    const entries = sampleEntries();
    checkpointsModal(entries);
    const buttons = document.querySelectorAll(".checkpoint-restore");
    expect(buttons.length).toBe(3);
    // The data-hash is the untruncated hash so the restore action gets the
    // exact snapshot to rewind to.
    expect(buttons[0].dataset.hash).toBe(entries[0].hash);
    expect(buttons[0].dataset.action).toBe("restore-checkpoint");
  });

  it("marks the current position when a head hash matches an entry", () => {
    const entries = sampleEntries();
    checkpointsModal(entries, { head: entries[1].hash });
    const body = document.querySelector("#modalContent");
    const currentRow = body.querySelector(".checkpoint-row.is-current");
    expect(currentRow).not.toBeNull();
    expect(currentRow.querySelector(".checkpoint-current").textContent).toBe("current");
    // Only one row is marked current.
    expect(body.querySelectorAll(".checkpoint-current").length).toBe(1);
  });

  it("does not mark any row current when head is null", () => {
    checkpointsModal(sampleEntries());
    expect(document.querySelector(".checkpoint-row.is-current")).toBeNull();
    expect(document.querySelector(".checkpoint-current")).toBeNull();
  });

  it("the root commit (empty workspace baseline) is also restorable", () => {
    checkpointsModal(sampleEntries());
    const rows = document.querySelectorAll(".checkpoint-row");
    const rootRow = rows[rows.length - 1];
    expect(rootRow.querySelector(".checkpoint-restore")).not.toBeNull();
    expect(rootRow.querySelector(".checkpoint-label").textContent).toBe("baseline");
  });

  it("renders the destructive-restore warning footnote", () => {
    checkpointsModal(sampleEntries());
    const body = document.querySelector("#modalContent");
    expect(body.querySelector(".checkpoints-foot")).not.toBeNull();
    expect(body.querySelector(".checkpoints-foot").textContent).toContain("rewinds");
    expect(body.querySelector(".checkpoints-foot").textContent).toContain("never touched");
  });

  it("renders an empty state when there are no entries", () => {
    checkpointsModal([]);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("No snapshots yet");
    expect(body.querySelectorAll(".checkpoint-row").length).toBe(0);
  });

  it("renders an empty state for a null entries list", () => {
    checkpointsModal(null);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("No checkpoints for this workspace");
  });

  it("escapes the commit subject so it can never inject markup", () => {
    checkpointsModal([
      { hash: "x".repeat(40), subject: "<script>alert(1)</script>" },
      { hash: "y".repeat(40), subject: "oxagent checkpoint root" },
    ]);
    const body = document.querySelector("#modalContent");
    expect(body.querySelector(".checkpoint-subject script")).toBeNull();
    // The raw text is present (escaped), not executed as a tag.
    expect(body.querySelector(".checkpoint-subject").textContent).toContain("<script>");
  });

  it("handles a missing subject with a fallback label", () => {
    checkpointsModal([
      { hash: "c".repeat(40), subject: "" },
      { hash: "a".repeat(40), subject: "" },
    ]);
    const subjects = [...document.querySelectorAll(".checkpoint-subject")].map((el) => el.textContent);
    // The non-baseline row with no subject falls back to "(no message)"; the
    // baseline row falls back to "baseline (empty workspace)".
    expect(subjects[0]).toContain("no message");
    expect(subjects[1]).toContain("baseline (empty workspace)");
  });

  it("renders a View diff button per row (the CLI /diff parity)", () => {
    const entries = sampleEntries();
    checkpointsModal(entries);
    const buttons = document.querySelectorAll(".checkpoint-diff-btn");
    expect(buttons.length).toBe(3);
    // The button carries the full hash for the fetch action.
    expect(buttons[0].dataset.action).toBe("view-checkpoint-diff");
    expect(buttons[0].dataset.hash).toBe(entries[0].hash);
    expect(buttons[0].textContent).toBe("View diff");
  });

  it("renders an opened diff inline instead of its button", () => {
    const entries = sampleEntries();
    checkpointsModal(entries, { diffs: { [entries[0].hash]: "diff --git a/a.txt" } });
    const body = document.querySelector("#modalContent");
    const rows = body.querySelectorAll(".checkpoint-row");
    // The first row's diff is open; the others still offer the button.
    expect(rows[0].querySelector(".checkpoint-diff")).not.toBeNull();
    expect(rows[0].querySelector(".checkpoint-diff").textContent).toContain("diff --git a/a.txt");
    expect(rows[0].querySelector(".checkpoint-diff-btn")).toBeNull();
    expect(rows[1].querySelector(".checkpoint-diff-btn")).not.toBeNull();
    // The open diff never removes the row's Restore action.
    expect(rows[0].querySelector(".checkpoint-restore")).not.toBeNull();
  });

  it("renders an honest no-changes note for an empty diff", () => {
    const entries = sampleEntries();
    checkpointsModal(entries, { diffs: { [entries[0].hash]: "" } });
    const body = document.querySelector("#modalContent");
    expect(body.querySelector(".checkpoint-diff").textContent).toContain("no changes");
  });
});
