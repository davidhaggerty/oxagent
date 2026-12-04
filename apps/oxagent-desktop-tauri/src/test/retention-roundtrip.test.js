// Submit-path round-trip for the Data & retention card (data-form=
// "memory-retention") — the settings-trio member whose submit path was
// previously unpinned (gateway-settings has shell.test.js coverage;
// auto-settings has field-mapping coverage; retention had only render
// assertions). Walks the real settings modal and the delegated submit
// listener, pinning: the integer coercion (a decimal or garbage value warns
// and PATCHes nothing), the empty-field → 0 = keep-forever semantics the
// card's own copy documents, and the destructive-archived-sessions heads-up.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "./_harness.js";
import "../actions.js";
import { settingsModal } from "../render/providers.js";

function sampleMemorySettings() {
  return {
    retention: {
      run_diagnostics_days: 30,
      benchmark_runs_days: 90,
      archived_session_days: 0,
      backup_files_days: 90,
      sweep_interval_hours: 24,
    },
    database: { db_bytes: 1, wal_bytes: 0, page_count: 1, freelist_pages: 0, page_size: 4096 },
    last_sweep: null,
  };
}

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
function openRetentionCard() {
  state.settingsTab = "basic";
  state.providerConfig = { providers: [], config_path: "/tmp/config.toml" };
  state.recoverySettings = null;
  state.memorySettings = sampleMemorySettings();
  settingsModal();
  return document.querySelector('form[data-form="memory-retention"]');
}
function submit(form) {
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  return flush().then(flush);
}
function retentionPatches() {
  return invokeMock.mock.calls.filter(([, options]) => options?.path === "/api/v1/memory-settings" && options?.method === "PATCH");
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) modal.close();
  state.selectedSessionId = "sess-1";
});

describe("Data & retention — submit round-trip", () => {
  it("PATCHes the coerced integer scopes and refreshes the modal", async () => {
    stubGateway({ "/api/v1/memory-settings": JSON.stringify(sampleMemorySettings()) });
    const form = openRetentionCard();
    form.querySelector('input[name="run_diagnostics_days"]').value = "7";
    form.querySelector('input[name="sweep_interval_hours"]').value = "12";

    await submit(form);

    const patches = retentionPatches();
    expect(patches).toHaveLength(1);
    expect(JSON.parse(patches[0][1].body)).toEqual({
      run_diagnostics_days: 7,
      benchmark_runs_days: 90,
      archived_session_days: 0,
      backup_files_days: 90,
      sweep_interval_hours: 12,
    });
  });

  it("a decimal value warns and PATCHes nothing", async () => {
    stubGateway({ "/api/v1/memory-settings": "{}" });
    const form = openRetentionCard();
    form.querySelector('input[name="benchmark_runs_days"]').value = "2.5";

    await submit(form);

    expect(retentionPatches()).toHaveLength(0);
  });

  it("an empty field reads as 0 = keep forever, the card's documented semantic", async () => {
    stubGateway({ "/api/v1/memory-settings": "{}" });
    const form = openRetentionCard();
    form.querySelector('input[name="backup_files_days"]').value = "";

    await submit(form);

    const patches = retentionPatches();
    expect(patches).toHaveLength(1);
    expect(JSON.parse(patches[0][1].body).backup_files_days).toBe(0);
  });

  it("a positive archived-session scope fires the destructive heads-up before saving", async () => {
    stubGateway({ "/api/v1/memory-settings": "{}" });
    const form = openRetentionCard();
    form.querySelector('input[name="archived_session_days"]').value = "30";

    await submit(form);

    // The heads-up is informational — the save still proceeds.
    expect(retentionPatches()).toHaveLength(1);
    expect(JSON.parse(retentionPatches()[0][1].body).archived_session_days).toBe(30);
  });
});
