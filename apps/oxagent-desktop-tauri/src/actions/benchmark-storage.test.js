// Storage-modal flow tests through the REAL delegation (document-level click
// + submit listeners from actions.js): open → dry-run preview (both scopes) →
// destructive confirm → real purge → refresh. Plus the API-error inline path.

import { describe, it, expect, beforeEach } from "vitest";
import { invokeMock } from "../test/_harness.js";
import "../actions.js";
import { lastStorageState } from "../render/benchmarks/storage.js";

function openStorage() {
  const btn = document.createElement("button");
  btn.dataset.action = "open-storage";
  document.body.appendChild(btn);
  btn.click();
  btn.remove();
  return document.querySelector('#modal form[data-form="storage-purge"]');
}

function submitPreview(scope, value) {
  const form = document.querySelector('#modal form[data-form="storage-purge"]');
  form.querySelector('select[name="scope"]').value = scope;
  form.querySelector('input[name="days"]').value = String(value);
  form.querySelector('input[name="keep"]').value = String(value);
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 0, would_purge: [] }) }));
});

describe("storage purge flow (real delegation)", () => {
  it("previews with dry_run:true and the age scope from the form", async () => {
    const form = openStorage();
    expect(form).not.toBeNull();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 2, would_purge: ["r1", "r2"] }) }));
    submitPreview("age", 45);
    await flush();
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmark-runs/purge",
      method: "POST",
      body: JSON.stringify({ dry_run: true, older_than_days: 45 }),
    }));
    const updated = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(updated.textContent).toContain("2 terminal runs would be purged");
    expect(updated.querySelector('[data-action="purge-storage-runs"]')).not.toBeNull();
  });

  it("previews the keep scope as keep:N", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 0, would_purge: [] }) }));
    submitPreview("keep", 2);
    await flush();
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmark-runs/purge",
      method: "POST",
      body: JSON.stringify({ dry_run: true, keep: 2 }),
    }));
  });

  it("stores the candidates payload on the preview so the render can group by benchmark (#759)", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({
      count: 3,
      would_purge: ["r1", "r2", "r3"],
      candidates: [
        { run_id: "r1", benchmark_id: "oxmark-14" },
        { run_id: "r2", benchmark_id: "oxmark-14" },
        { run_id: "r3", benchmark_id: "py-lint" },
      ],
    }) }));
    submitPreview("age", 30);
    await flush();
    expect(lastStorageState().preview.candidates).toEqual([
      { run_id: "r1", benchmark_id: "oxmark-14" },
      { run_id: "r2", benchmark_id: "oxmark-14" },
      { run_id: "r3", benchmark_id: "py-lint" },
    ]);
    // The grouped render is what the operator sees (route order: oxmark-14 first).
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.querySelectorAll(".storage-preview-group")).toHaveLength(2);
    expect(form.querySelectorAll(".storage-preview-group-head")[1].textContent).toContain("py-lint · 1 run");
  });

  it("purges for real only after the confirm sheet, acting on the previewed scope + value", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 2, would_purge: ["r1", "r2"] }) }));
    submitPreview("age", 45);
    await flush();
    // The confirm sheet replaces the storage sheet in the same modal slot
    // (the title rides modalHead OUTSIDE the form — assert on the modal root).
    document.querySelector('[data-action="purge-storage-runs"]').click();
    const confirm = document.querySelector('#modal form[data-form="confirm"]');
    expect(confirm).not.toBeNull();
    expect(document.querySelector("#modal").textContent).toContain("Purge 2 benchmark runs?");
    expect(confirm.textContent).toContain("older than 45 days");
    invokeMock.mockClear();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 0, would_purge: [] }) }));
    confirm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();
    const purge = invokeMock.mock.calls.find(([, args]) => args?.path === "/api/v1/benchmark-runs/purge");
    expect(purge).toBeTruthy();
    expect(purge[1].body).toBe(JSON.stringify({ older_than_days: 45 }));
    // The refresh after the mutation re-reads the lab data.
    expect(invokeMock.mock.calls.some(([, args]) => args?.path?.startsWith("/api/v1/benchmark-results"))).toBe(true);
  });

  it("surfaces a preview failure inline without arming the purge", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 400, body: JSON.stringify({ error: "specify exactly one scope" }) }));
    submitPreview("age", 30);
    await flush();
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.querySelector(".modal-error")).not.toBeNull();
    expect(form.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(lastStorageState().preview).toBeNull();
  });

  // The preview is a snapshot: the Purge button acts on the scope + value it
  // was computed from, so an edit after the preview must disarm it — the
  // operator's new cutoff would otherwise be silently dropped and the purge
  // would take the old set.
  it("an edit to the cutoff drops the preview and disarms the purge", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 2, would_purge: ["r1", "r2"] }) }));
    submitPreview("age", 30);
    await flush();
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(form.querySelector('[data-action="purge-storage-runs"]')).not.toBeNull();
    // The operator changes the cutoff — the armed button goes with it.
    const days = form.querySelector('input[name="days"]');
    days.value = "7";
    days.dispatchEvent(new Event("input", { bubbles: true }));
    await flush();
    const after = document.querySelector('#modal form[data-form="storage-purge"]');
    expect(after.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(after.querySelector("[data-storage-stale]").textContent).toContain("preview again");
    expect(lastStorageState().preview).toBeNull();
  });

  it("switching the scope drops the preview too", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 2, would_purge: ["r1", "r2"] }) }));
    submitPreview("age", 30);
    await flush();
    const scope = document.querySelector('#modal form[data-form="storage-purge"] select[name="scope"]');
    scope.value = "keep";
    scope.dispatchEvent(new Event("change", { bubbles: true }));
    await flush();
    expect(document.querySelector('[data-action="purge-storage-runs"]')).toBeNull();
    expect(lastStorageState().preview).toBeNull();
  });

  it("the purge acts on the preview's snapshot, not on the form's later values", async () => {
    openStorage();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ count: 2, would_purge: ["r1", "r2"] }) }));
    submitPreview("age", 45);
    await flush();
    // The preview records what it was computed from.
    expect(lastStorageState().preview.scope).toBe("age");
    expect(lastStorageState().preview.value).toBe(45);
    document.querySelector('[data-action="purge-storage-runs"]').click();
    const confirm = document.querySelector('#modal form[data-form="confirm"]');
    expect(confirm.textContent).toContain("older than 45 days");
  });
});
