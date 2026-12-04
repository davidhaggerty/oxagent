// The Settings → Basic "Data & retention" card: the operator-facing contract
// for age-based database retention. Retention must be explicit and up front —
// the card renders on the FIRST settings tab with the live database size
// profile, the five [memory.retention] knobs (0 = keep forever), the last
// sweep's outcome, and an on-demand purge button.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { settingsModal } from "./providers.js";

function sampleMemorySettings() {
  return {
    retention: {
      run_diagnostics_days: 30,
      benchmark_runs_days: 0,
      archived_session_days: 0,
      backup_files_days: 90,
      sweep_interval_hours: 24,
    },
    database: {
      db_bytes: 110_830_000,
      wal_bytes: 4_200_000,
      page_count: 25_906,
      freelist_pages: 208,
      page_size: 4096,
    },
    last_sweep: null,
  };
}

beforeEach(() => {
  // state.js binds the modal elements at import — never detach them, just
  // clear the previous render.
  const content = document.getElementById("modalContent");
  if (content) content.innerHTML = "";
  localStorage.removeItem("oxagent.retentionNoticeSeen");
  state.settingsTab = "basic";
  state.providerConfig = { providers: [], config_path: "/tmp/config.toml" };
  state.recoverySettings = null;
  state.memorySettings = null;
});

describe("Settings → Basic — Data & retention", () => {
  it("renders the retention knobs, the database size line, and the purge button", () => {
    state.memorySettings = sampleMemorySettings();
    settingsModal();
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("Data & retention");
    expect(content).toContain("0 = keep forever");

    const form = document.querySelector('form[data-form="memory-retention"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('input[name="run_diagnostics_days"]').value).toBe("30");
    expect(form.querySelector('input[name="benchmark_runs_days"]').value).toBe("0");
    expect(form.querySelector('input[name="archived_session_days"]').value).toBe("0");
    expect(form.querySelector('input[name="backup_files_days"]').value).toBe("90");
    expect(form.querySelector('input[name="sweep_interval_hours"]').value).toBe("24");

    expect(content).toContain("reclaimable");
    expect(content).toContain("No sweep has run yet");
    expect(form.querySelector('[data-action="purge-memory"]')).not.toBeNull();
    expect(form.querySelector('button[type="submit"]').textContent).toContain("Save retention");
    // Destructive-trigger tint: "Purge now…" deletes data,
    // so it carries the danger tint like the benchmark storage purge — the two
    // purge flows once disagreed (one red, one plain).
    expect(form.querySelector('[data-action="purge-memory"]').classList.contains("danger")).toBe(true);
    // The actions row is a plain button row, never a segment-control: segment
    // styling forced borderless 11px buttons into a pill track and the purge
    // button overflowed the card edge (the "broken button" regression).
    const actionsRow = form.querySelector(".retention-actions");
    expect(actionsRow).not.toBeNull();
    expect(actionsRow.classList.contains("button-row")).toBe(true);
    expect(actionsRow.classList.contains("segment-control")).toBe(false);
  });

  it("states what each scope deletes, not just how many days", () => {
    state.memorySettings = sampleMemorySettings();
    settingsModal();
    const content = document.querySelector("#modalContent").textContent;
    // A bare day count never said whether a sweep deletes a transcript or a
    // run step, and an operator cannot consent to what the card will not name.
    expect(content).toContain("Run summaries and transcripts stay");
    expect(content).toContain("Labeled runs always survive");
    expect(content).toContain("Deletes the session and its transcript");
    expect(content).toContain("The newest backup is always kept");
  });

  it("discloses on first open what the sweeps are — once", () => {
    state.memorySettings = sampleMemorySettings();
    settingsModal();
    const notice = document.querySelector("#modalContent .retention-notice");
    expect(notice).not.toBeNull();
    // The card is the only automatic deletion surface in the app, and the note
    // says so rather than implying a "retention" card means nothing expires.
    expect(notice.textContent).toMatch(/only place OxAgent deletes anything automatically/);
    expect(notice.textContent).toMatch(/Transcripts are never aged out/);
    expect(notice.querySelector('[data-action="dismiss-retention-notice"]')).not.toBeNull();

    // Dismissed means dismissed: the note is a one-time disclosure, not a
    // banner on every open.
    localStorage.setItem("oxagent.retentionNoticeSeen", "true");
    settingsModal();
    expect(document.querySelector("#modalContent .retention-notice")).toBeNull();
  });

  it("renders the last sweep summary when a sweep has run", () => {
    state.memorySettings = {
      ...sampleMemorySettings(),
      last_sweep: {
        run_events_deleted: 12,
        run_steps_deleted: 3,
        flight_receipts_deleted: 1,
        benchmark_runs_purged: 2,
        archived_sessions_deleted: 0,
        backup_files_deleted: 1,
        errors: [],
        duration_ms: 40,
        vacuumed: true,
        db_bytes_before: 200,
        db_bytes_after: 100,
        freelist_pages_after: 0,
        finished_at: "2026-09-03T10:00:00Z",
      },
    };
    settingsModal();
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("Last sweep");
    expect(content).toContain("vacuumed");
  });

  it("keeps the card on a Loading hint until memory settings arrive", () => {
    settingsModal();
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("Data & retention");
    expect(document.querySelector('form[data-form="memory-retention"]')).toBeNull();
  });
});
