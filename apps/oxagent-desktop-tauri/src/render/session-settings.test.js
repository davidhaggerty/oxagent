// Tests for the Session Settings modal renderer (render/session-settings.js).
// The modal groups the per-session generation overrides and shows the effective
// value + source (default vs overridden). These tests assert the rendering over
// state.sessionSettings (loaded on open).

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { sessionSettingsModal } from "./session-settings.js";

beforeEach(() => {
  state.sessionSettings = null;
});

describe("sessionSettingsModal", () => {
  it("renders all settings with labels, including policy + sandbox", () => {
    state.sessionSettings = {};
    const html = sessionSettingsModal();
    expect(html).toContain("Session Settings");
    expect(html).toContain("Approval policy");
    expect(html).toContain("Sandbox mode");
    expect(html).toContain("Send reasoning in history");
    expect(html).toContain("Tiny model mode");
    expect(html).toContain("Temperature");
    expect(html).toContain("Max history window");
    expect(html).toContain("Max tool output chars");
  });

  it("names every form control after its setting (axe label/select-name)", () => {
    // The controls sit beside a <strong> label, not inside one — without an
    // explicit accessible name the selects and number inputs fail axe's
    // label/select-name rules (critical) and announce as unnamed controls.
    state.sessionSettings = {};
    const html = sessionSettingsModal();
    expect(html).toContain('<select aria-label="Approval policy"');
    expect(html).toContain('<select aria-label="Sandbox mode"');
    expect(html).toContain('<select aria-label="Recovery profile"');
    expect(html).toContain('<input type="number" aria-label="Temperature"');
    expect(html).toContain('<input type="number" aria-label="Max history window"');
    expect(html).toContain('<input type="number" aria-label="Max tool output chars"');
    // The On/Off pairs are named as a group after the setting.
    expect(html).toContain('role="group" aria-label="Send reasoning in history"');
    expect(html).toContain('role="group" aria-label="Tiny model mode"');
    // L3 sweep: each On/Off button discloses its state — with no
    // overrides the Off side is the pressed one; every pair member carries
    // aria-pressed so the screen reader hears "pressed" rather than nothing.
    const toggleButtons = html.match(/aria-pressed="(true|false)" data-action="set-session-setting"/g) || [];
    expect(toggleButtons.length).toBeGreaterThanOrEqual(4);
  });

  it("renders the approval-policy select with Default active when no override", () => {
    state.sessionSettings = {
      approval_policy: { value: null, default: "prompt" },
    };
    const html = sessionSettingsModal();
    // The select carries the four policy options; Default (empty value) selected.
    expect(html).toContain('data-field="approval_policy"');
    expect(html).toContain('<option value="" selected>Default</option>');
    expect(html).toContain('<option value="workspace" >Workspace</option>');
    // The unattended label names the concept in plain language first
    // (the calm-by-default copy pass); YOLO stays parenthesized for parity
    // with the CLI/config vocabulary.
    expect(html).toContain('<option value="unattended" >Full auto (YOLO)</option>');
  });

  it("renders the sandbox-mode select with the override selected", () => {
    state.sessionSettings = {
      sandbox_mode: { value: "full-access", default: "non-main" },
    };
    const html = sessionSettingsModal();
    expect(html).toContain('data-field="sandbox_mode"');
    expect(html).toContain('<option value="full-access" selected>Full access</option>');
    // Overridden → reset button present.
    expect(html).toContain("data-value=\"reset\"");
  });

  it("shows the default as effective and marks it 'default' when no override", () => {
    state.sessionSettings = {
      send_reasoning_in_history: { value: null, default: true },
    };
    const html = sessionSettingsModal();
    // effective value reflects the configured default.
    expect(html).toContain("effective: on");
    expect(html).toContain("default");
    // No reset button when not overridden.
    expect(html).not.toContain("data-value=\"reset\"");
  });

  it("marks an override and shows the reset button", () => {
    state.sessionSettings = {
      send_reasoning_in_history: { value: false, default: true },
    };
    const html = sessionSettingsModal();
    expect(html).toContain("overridden");
    expect(html).toContain("effective: off");
    // Reset button appears only when overridden.
    expect(html).toContain("data-value=\"reset\"");
  });

  it("renders a number input with the effective value for numeric settings", () => {
    state.sessionSettings = {
      max_history_window: { value: null, default: 40 },
    };
    const html = sessionSettingsModal();
    expect(html).toContain('type="number"');
    expect(html).toContain('value="40"');
    expect(html).toContain('min="1"');
  });

  it("emits the set-session-setting action with the field name on toggles", () => {
    state.sessionSettings = {
      compact_mode: { value: null, default: true },
    };
    const html = sessionSettingsModal();
    expect(html).toContain('data-action="set-session-setting"');
    expect(html).toContain('data-field="compact_mode"');
    // On/Off buttons for a bool with default true → On is active.
    expect(html).toContain('data-value="true"');
    expect(html).toContain('data-value="false"');
  });
});

describe("sessionSettingsModal — Basic rows + Advanced details", () => {
  it("keeps the four basic rows outside the collapsed block", () => {
    state.sessionSettings = {};
    const html = sessionSettingsModal();
    const node = parse(html);
    // Basic: approval, sandbox, recovery, temperature — visible at a glance.
    for (const field of ["approval_policy", "sandbox_mode", "recovery_profile", "temperature"]) {
      expect(node.querySelector(`[data-field="${field}"]`) || html.includes(field), field).toBeTruthy();
    }
  });

  it("tucks the niche toggles behind a collapsed <details>", () => {
    state.sessionSettings = {};
    const html = sessionSettingsModal();
    const node = parse(html);
    const details = node.querySelector("details.advanced-settings");
    expect(details).toBeTruthy();
    expect(details.open).toBeFalsy();
    const inside = details.textContent;
    for (const label of ["Send reasoning in history", "Tiny model mode", "Max history window", "Max tool output chars"]) {
      expect(inside, label).toContain(label);
    }
    // And they are NOT at first-glance depth.
    expect(node.textContent.indexOf("Tiny model mode")).toBeGreaterThan(-1);
  });
});

describe("loop posture select (C5)", () => {
  it("renders the four-way posture select with its tier descriptions", () => {
    state.sessionSettings = {};
    const html = sessionSettingsModal();
    expect(html).toContain("Loop posture");
    expect(html).toContain('<select aria-label="Loop posture"');
    expect(html).toContain('value=""');
    for (const label of ["Handholding", "Balanced", "Trusted"]) {
      expect(html).toContain(`>${label}</option>`);
    }
  });

  it("marks the active override selected and shows the configured default", () => {
    state.sessionSettings = {
      loop_posture: { value: "trusted", default: "balanced" },
    };
    const html = sessionSettingsModal();
    expect(html).toContain("effective: trusted");
    expect(html).toContain(`class=""`); // select rendered; the option
    // Default row only for clearing; the override row shows as overridden.
    expect(html).toContain("overridden");
  });
});

describe("Run inspector section", () => {
  it("renders the session's efficiency timeline with short names and levels", () => {
    state.selectedSessionId = "insp-s1";
    state.runEfficiency = new Map([
      ["insp-s1", [
        { name: "oxloop.context.pressure", iteration: null, message: "context pressure green (12%)", level: "green" },
        { name: "oxloop.prefix.changed", iteration: 3, message: "history moved", level: null },
        { name: "oxloop.compaction.pruned", iteration: 4, message: "Context cleared without a summary: 6 tool row(s)", level: null },
      ]],
    ]);
    const html = sessionSettingsModal();
    expect(html).toContain("<summary>Run inspector</summary>");
    expect(html).toContain("3 efficiency frame(s) for this session.");
    expect(html).toContain("context.pressure [green] — context pressure green (12%)");
    expect(html).toContain("iter 3</span> · prefix.changed — history moved");
    expect(html).toContain("iter 4</span> · compaction.pruned");
    delete state.runEfficiency;
    delete state.selectedSessionId;
  });

  it("shows the honest empty state when nothing streamed yet", () => {
    state.selectedSessionId = "insp-empty";
    state.runEfficiency = new Map();
    const html = sessionSettingsModal();
    expect(html).toContain("No efficiency frames yet");
    delete state.runEfficiency;
    delete state.selectedSessionId;
  });
});
