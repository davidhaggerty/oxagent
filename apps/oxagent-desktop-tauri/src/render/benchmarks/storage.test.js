// Storage-modal render tests: the destructive gate's shape — no Purge button
// without a preview, the preview's count + capped id list when present, and
// the fresh-open reset that re-earns the gate every session. Plus the
// preview's snapshot contract: an edit to the scope or the number drops it.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../../test/_harness.js";
import { storageModal, setStorageState, openStorageModal, lastStorageState, invalidateStoragePreview } from "./storage.js";

beforeEach(() => {
  // The module keeps its last state across tests — reset to the open-storage
  // shape (the same thing the lab button does).
  openStorageModal();
  state.centerTab = "benchmarks";
});

describe("storage modal render", () => {
  it("opens with both scopes and NO purge button until a preview exists", () => {
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('select[name="scope"] option[value="age"]')).not.toBeNull();
    expect(form.querySelector('select[name="scope"] option[value="keep"]')).not.toBeNull();
    expect(form.querySelector('input[name="days"]')).not.toBeNull();
    expect(form.querySelector('input[name="keep"]')).not.toBeNull();
    // The destructive action is not rendered before the dry-run gate.
    expect(form.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(form.textContent).toContain("Preview first");
  });

  it("renders the preview count, its scope sentence, the id list capped at 8, and the purge button", () => {
    const ids = Array.from({ length: 10 }, (_, i) => `run-${i}`);
    setStorageState({ preview: { scope: "age", value: 30, count: 10, would_purge: ids } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.textContent).toContain("10 terminal runs would be purged (older than 30 days).");
    const idsBlock = form.querySelector(".storage-preview-ids");
    expect(idsBlock).not.toBeNull();
    expect(idsBlock.textContent).toContain("run-0");
    expect(idsBlock.textContent).toContain("run-7");
    expect(idsBlock.textContent).not.toContain("run-8\n");
    expect(idsBlock.textContent).toContain("+2 more");
    const purge = form.querySelector('[data-action="purge-storage-runs"]');
    expect(purge).not.toBeNull();
    expect(purge.textContent).toContain("Purge 10 runs");
  });

  it("renders the keep-scope sentence when the preview was count-based", () => {
    setStorageState({ scope: "keep", keep: 3, preview: { scope: "keep", value: 3, count: 1, would_purge: ["only-run"] } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.textContent).toContain("1 terminal run would be purged (beyond the newest 3 per benchmark).");
    expect(form.querySelector('[data-action="purge-storage-runs"]').textContent).toContain("Purge 1 run");
  });

  it("groups the preview by benchmark when candidates ride the response (#759 consumer)", () => {
    state.benchmarkResults = {
      benchmarks: [
        { benchmark_id: "oxmark-14", name: "OxMark 14" },
        { benchmark_id: "py-lint", name: "Python Lint" },
      ],
    };
    setStorageState({
      preview: {
        scope: "age",
        value: 30,
        count: 4,
        would_purge: ["a", "b", "c", "d"],
        candidates: [
          { run_id: "a", benchmark_id: "oxmark-14" },
          { run_id: "b", benchmark_id: "oxmark-14" },
          { run_id: "c", benchmark_id: "py-lint" },
          { run_id: "d", benchmark_id: "py-lint" },
        ],
      },
    });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    const groups = form.querySelectorAll(".storage-preview-group");
    expect(groups).toHaveLength(2);
    // Group heads carry the loaded definition NAME + per-group counts.
    expect(groups[0].querySelector(".storage-preview-group-head").textContent).toContain("OxMark 14 · 2 runs");
    expect(groups[1].querySelector(".storage-preview-group-head").textContent).toContain("Python Lint · 2 runs");
    // Each id sits under its own benchmark's group, not a shared flat list.
    expect(groups[0].querySelector(".storage-preview-ids").textContent).toContain("a\nb");
    expect(groups[1].querySelector(".storage-preview-ids").textContent).toContain("c\nd");
    // Group order follows the candidates' first-appearance order.
    expect(groups[0].textContent).toContain("a");
    // The count line + purge gate are untouched by the grouping.
    expect(form.textContent).toContain("4 terminal runs would be purged");
    expect(form.querySelector('[data-action="purge-storage-runs"]').textContent).toContain("Purge 4 runs");
    // No flat fallback block when candidates are present.
    expect(form.querySelector(".storage-preview > pre")).toBeNull();
  });

  it("falls back to the benchmark id for unknown definitions and caps groups at 8", () => {
    const ids = (n) => `${n}`.padStart(4, "r");
    const candidates = Array.from({ length: 9 }, (_, i) => ({ run_id: ids(i), benchmark_id: `bench-${i}` }));
    setStorageState({ scope: "keep", keep: 1, preview: { scope: "keep", value: 1, count: 9, would_purge: [], candidates } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    const groups = form.querySelectorAll(".storage-preview-group");
    expect(groups).toHaveLength(8);
    // No definition for bench-0 → the id itself is the head.
    expect(groups[0].querySelector(".storage-preview-group-head").textContent).toContain("bench-0 · 1 run");
    expect(form.querySelector(".storage-preview-more").textContent).toContain("+1 more benchmark");
  });

  it("renders an inline error and no purge button when the preview fails", () => {
    setStorageState({ error: "specify exactly one of `older_than_days`" });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.querySelector(".modal-error").textContent).toContain("exactly one");
    expect(form.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
  });

  it("a fresh open drops a prior preview (the gate is re-earned) but keeps the chosen cutoffs", () => {
    setStorageState({ scope: "keep", keep: 2, preview: { scope: "keep", value: 2, count: 5, would_purge: [] } });
    expect(lastStorageState().preview).not.toBeNull();
    openStorageModal();
    expect(lastStorageState().preview).toBeNull();
    expect(lastStorageState().scope).toBe("keep");
    expect(lastStorageState().keep).toBe(2);
    expect(document.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
  });

  // The preview is a SNAPSHOT of the scope + value it was computed from; an
  // edit to the form invalidates it, so the armed button never acts on a set
  // the form disagrees with.
  it("an edit to the number drops the preview and disarms the purge", () => {
    setStorageState({ preview: { scope: "age", value: 30, count: 4, would_purge: ["r1"] } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.querySelector('[data-action="purge-storage-runs"]')).not.toBeNull();
    form.querySelector('input[name="days"]').value = "7";
    expect(invalidateStoragePreview(form)).toBe(true);
    const after = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(after.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(after.querySelector("[data-storage-stale]").textContent).toContain("preview again");
    expect(lastStorageState().preview).toBeNull();
  });

  it("an edit to the scope drops the preview too", () => {
    setStorageState({ preview: { scope: "age", value: 30, count: 4, would_purge: ["r1"] } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    form.querySelector('select[name="scope"]').value = "keep";
    expect(invalidateStoragePreview(form)).toBe(true);
    expect(document.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(lastStorageState().preview).toBeNull();
  });

  it("an edit that leaves the scope + value alone keeps the preview armed", () => {
    setStorageState({ preview: { scope: "age", value: 30, count: 4, would_purge: ["r1"] } });
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    // The form matches the preview's scope + value (the modal remembers the
    // last-chosen scope, so this test states it).
    form.querySelector('select[name="scope"]').value = "age";
    form.querySelector('input[name="days"]').value = "30";
    expect(invalidateStoragePreview(form)).toBe(false);
    expect(document.querySelector('[data-action="purge-storage-runs"]')).not.toBeNull();
    expect(lastStorageState().preview).not.toBeNull();
  });
});
