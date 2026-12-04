// Tests for the Auto settings form → PATCH body mapping
// (autoSettingsBodyFromForm in actions/shell.js). The cohort is a table of
// rows, not flat FormData, so the body builder walks the live <form> DOM.
// These tests mount a synthetic form matching the modal's markup and assert
// the exact PATCH body shape the gateway expects.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./_harness.js";
import { autoSettingsBodyFromForm } from "../actions/shell.js";

beforeEach(() => {
  localStorage.clear();
  state.selectedSessionId = "s1";
  document.getElementById("modalContent").innerHTML = "";
});

// Build a synthetic <form> matching autoSettingsModal's markup, populate the
// fields, and return it. Defaults mirror a fresh settings blob.
function mountForm({
  engine = "prompt",
  routerModel = "",
  cohortLabel = "",
  maxChars = 4000,
  preferLocal = true,
  enabled = true,
  rows = [],
} = {}) {
  const rowsHtml = rows.map((r) => `<tr class="auto-roster-row" data-agent="${r.name}">
    <td class="auto-roster-check"><input type="checkbox" name="cohort-include" value="${r.name}" ${r.include ? "checked" : ""}></td>
    <td class="auto-roster-name">${r.name}</td>
    <td class="auto-roster-model">${r.model || ""}</td>
    <td class="auto-roster-priority"><input type="range" name="cohort-priority" min="-10" max="10" value="${r.priority ?? 0}" data-agent="${r.name}"></td>
    <td class="auto-roster-exec"><input type="checkbox" name="cohort-exec" value="${r.name}" ${r.exec ? "checked" : ""}></td>
  </tr>`).join("");
  const form = document.createElement("form");
  form.innerHTML = `
    <select name="engine"><option value="${engine}" selected>${engine}</option></select>
    <select name="router_model"><option value="${routerModel}" selected>${routerModel}</option></select>
    <input name="cohort_label" value="${cohortLabel}">
    <input name="max_message_chars" value="${maxChars}">
    <input type="checkbox" name="prefer_local" ${preferLocal ? "checked" : ""}>
    <input type="checkbox" name="enabled" ${enabled ? "checked" : ""}>
    <table class="auto-roster"><tbody>${rowsHtml}</tbody></table>`;
  document.getElementById("modalContent").appendChild(form);
  return form;
}

describe("autoSettingsBodyFromForm", () => {
  it("maps simple fields and sends booleans as booleans", () => {
    const form = mountForm({ engine: "complexity", maxChars: 8000, preferLocal: false, enabled: true });
    const body = autoSettingsBodyFromForm(form);
    expect(body.engine).toBe("complexity");
    expect(body.prefer_local).toBe(false);
    expect(body.enabled).toBe(true);
    expect(body.max_message_chars).toBe(8000);
  });

  it("sends an empty cohort_members when no rows are checked", () => {
    const form = mountForm({ rows: [
      { name: "a", include: false, priority: 0, exec: false },
      { name: "b", include: false, priority: 0, exec: false },
    ] });
    expect(autoSettingsBodyFromForm(form).cohort_members).toEqual([]);
  });

  it("includes only checked rows, carrying priority + exec flag", () => {
    const form = mountForm({ rows: [
      { name: "grug", include: true, priority: 5, exec: false },
      { name: "kimi", include: false, priority: 9, exec: true },
      { name: "qwen", include: true, priority: -3, exec: true },
    ] });
    expect(autoSettingsBodyFromForm(form).cohort_members).toEqual([
      { name: "grug", priority: 5, execution_only: false },
      { name: "qwen", priority: -3, execution_only: true },
    ]);
  });

  it("defaults priority to 0 when the range is missing", () => {
    // Synthetic: a row with a checked include but no priority input.
    const form = document.createElement("form");
    form.innerHTML = `<table><tbody>
      <tr class="auto-roster-row" data-agent="solo">
        <td><input type="checkbox" name="cohort-include" value="solo" checked></td>
        <td><input type="checkbox" name="cohort-exec" value="solo"></td>
      </tr></tbody></table>
      <select name="engine"><option value="prompt" selected>prompt</option></select>
      <select name="router_model"><option value="" selected></option></select>
      <input name="cohort_label" value="">
      <input name="max_message_chars" value="4000">`;
    document.getElementById("modalContent").appendChild(form);
    expect(autoSettingsBodyFromForm(form).cohort_members).toEqual([
      { name: "solo", priority: 0, execution_only: false },
    ]);
  });

  it("maps router_model empty-string to null (the Default option) and a name to itself", () => {
    const formDefault = mountForm({ routerModel: "" });
    expect(autoSettingsBodyFromForm(formDefault).router_model).toBeNull();
    const formNamed = mountForm({ routerModel: "grug" });
    expect(autoSettingsBodyFromForm(formNamed).router_model).toBe("grug");
  });

  it("maps empty cohort_label to null", () => {
    const form = mountForm({ cohortLabel: "" });
    expect(autoSettingsBodyFromForm(form).cohort_label).toBeNull();
    const form2 = mountForm({ cohortLabel: "My team" });
    expect(autoSettingsBodyFromForm(form2).cohort_label).toBe("My team");
  });

  it("falls back to 4000 for invalid max_message_chars", () => {
    const form = mountForm({ maxChars: NaN });
    // NaN becomes 0 via Number(); builder treats <=0 as 4000.
    expect(autoSettingsBodyFromForm(form).max_message_chars).toBe(4000);
  });
});
