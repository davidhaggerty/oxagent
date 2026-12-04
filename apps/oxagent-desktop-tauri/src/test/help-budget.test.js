// The help-string line budget for the surfaces the Voice card audits
// (F-DEL-26, extended F-DEL-31, F-DEL-32, F-DEL-42): session-settings row help,
// wizard prose, the shortcuts cheatsheet's descriptions, the
// run-activity strip's phase labels, and the side-panel launcher's
// one-line card descriptions. The rendered
// line count can only be read in a real layout (happy-dom has none), so
// this pins the source-side ceiling that the LIVE measurement implies —
// the guard against a rewrite pasting prose the column can't hold.
//
// The measured basis: at the modal's default window the Session Settings
// desc column holds ~110 characters per line, and its longest row (Loop
// posture, 217ch) renders exactly 2 lines — the budget. The caps below are
// that budget plus headroom; the wizard's literal hints are all under half
// a line by the same column.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");
const sessionSettings = () => readFileSync(join(SRC, "render/session-settings.js"), "utf8");
const wizard = () => readFileSync(join(SRC, "render/wizard.js"), "utf8");
const modalsSkills = () => readFileSync(join(SRC, "render/modals-skills.js"), "utf8");
const runActivity = () => readFileSync(join(SRC, "render/run-activity.js"), "utf8");
const sidePanelRegistry = () => readFileSync(join(SRC, "state/side-panel.js"), "utf8");

// The session-settings column: 217ch measured at 2 lines, cap at 240.
const DESC_CAP = 240;
// Literal hint strings in the wizard render inline or as the empty-state
// pair; 120 is more than double the longest today (50ch).
const HINT_CAP = 120;
// The shortcuts cheatsheet's descriptions sit in a <dl> beside their <kbd>;
// 120 is more than double the longest today (90ch, the Esc row).
const SHORTCUT_CAP = 120;
// The launcher card's <small>: one line by design — 120 is the hint budget
// (c26), double today's longest (57ch, Canvas).
const LAUNCHER_CAP = 120;

function sessionDescs() {
  return [...sessionSettings().matchAll(/\bdesc:\s*"([^"]+)"/g)].map((m) => m[1]);
}

/// The [key, description] tuples inside shortcutsModal's groups — the
/// cheatsheet's user-facing prose, which is what an operator reads to learn
/// what this app can do.
function shortcutDescs() {
  const fn = modalsSkills().slice(modalsSkills().indexOf("export function shortcutsModal"));
  return [...fn.matchAll(/\[\s*(?:`[^`]*`|"[^"]*")\s*,\s*"([^"]+)"\s*\]/g)].map((m) => m[1]);
}

function wizardHintLiterals() {
  const patterns = [
    /<span class="hint">([A-Z][^<${]*)<\/span>/g,
    /<p class="hint">([^<${]*)<\/p>/g,
    /wizard-empty"><p>([^<${]*)<\/p>/g,
  ];
  return patterns.flatMap((re) => [...wizard().matchAll(re)].map((m) => m[1]));
}

describe("session-settings row help stays inside its measured budget", () => {
  it("audits the full row set — the same 9 rows the live measurement reads", () => {
    expect(sessionDescs().length).toBeGreaterThanOrEqual(9);
  });

  it.each(sessionDescs().map((d) => [d.slice(0, 48), d]))(
    "desc ≤ the column cap: %s…",
    (_label, desc) => {
      expect(desc.length, `"${desc.slice(0, 70)}…"`).toBeLessThanOrEqual(DESC_CAP);
    },
  );

  it("no desc carries a paragraph break or markup the row can't flow", () => {
    for (const desc of sessionDescs()) {
      expect(desc).not.toMatch(/<|\n/);
    }
  });
});

describe("wizard hint literals stay inside their budget", () => {
  it("audits the literal hints — the rendered help strings", () => {
    // estLabel and the selected-count pill are computed; only literals are
    // pinnable here, and all three exist today.
    expect(wizardHintLiterals().length).toBeGreaterThanOrEqual(3);
  });

  it.each(wizardHintLiterals().map((h) => [h.slice(0, 48), h]))(
    "hint ≤ the cap: %s…",
    (_label, hint) => {
      expect(hint.length, `"${hint}"`).toBeLessThanOrEqual(HINT_CAP);
    },
  );
});

describe("the shortcuts cheatsheet descriptions stay inside their budget (F-DEL-31)", () => {
  it("audits the full cheatsheet — every binding explains itself", () => {
    // 13 rows across Global / Composer / Navigation. The count is the audit's
    // completeness: a new row joins the cap below automatically.
    expect(shortcutDescs().length).toBeGreaterThanOrEqual(13);
  });

  it.each(shortcutDescs().map((d) => [d.slice(0, 48), d]))(
    "description ≤ the cap: %s…",
    (_label, desc) => {
      expect(desc.length, `"${desc}"`).toBeLessThanOrEqual(SHORTCUT_CAP);
    },
  );

  it("no description carries markup the row can't flow", () => {
    for (const desc of shortcutDescs()) {
      expect(desc).not.toMatch(/<|\n/);
    }
  });
});

describe("the run-activity strip's labels stay bounded (F-DEL-32)", () => {
  it("every fixed label is short enough for the strip's one line", () => {
    // The strip's literal labels (Running, Thinking, Waiting for approval,
    // Goal · window N, …) render beside a spinner and an elapsed counter in
    // a narrow column under the composer; 40ch is double today's longest.
    const labels = [...runActivity().matchAll(/label:\s*(?:"([^"]+)"|\`([^\`$]+)\`)/g)]
      .map((m) => (m[1] ?? m[2]).trim())
      .filter((s) => s.length > 0);
    expect(labels.length).toBeGreaterThanOrEqual(8);
    for (const label of labels) {
      expect(label.length, `"${label}"`).toBeLessThanOrEqual(40);
    }
  });

  it("every variable slot renders through an explicit truncation bound", () => {
    // The three slots that can grow without limit: the running command's
    // target, the phase detail, and the goal's next action. Each carries its
    // own cap at the render path — a rewrite that drops one fails here.
    const src = runActivity();
    expect(src).toMatch(/truncateText\(activity\.target, 120\)/);
    expect(src).toMatch(/truncateText\(activity\.detail, 60\)/);
    expect(src).toMatch(/truncateText\(next, 90\)/);
  });
});

describe("the side-panel launcher's one-liners stay inside their budget (F-DEL-42)", () => {
  const panelTypeDescs = () =>
    [...sidePanelRegistry().matchAll(/\bdescription:\s*"([^"]+)"/g)].map((m) => m[1]);

  it("audits the full registry — every type's payoff line", () => {
    // The launcher grid renders each as the card's <small>; the count is the
    // audit's completeness (4 registered types), and a fifth joins the cap
    // below automatically — pairing with the icon-count pin in
    // teaching-empties.test.js.
    expect(panelTypeDescs().length).toBeGreaterThanOrEqual(3);
  });

  it.each(panelTypeDescs().map((d) => [d.slice(0, 48), d]))(
    "description ≤ the cap: %s…",
    (_label, desc) => {
      expect(desc.length, `"${desc}"`).toBeLessThanOrEqual(LAUNCHER_CAP);
    },
  );

  it("no payoff line carries markup the card can't flow", () => {
    for (const desc of panelTypeDescs()) {
      expect(desc).not.toMatch(/<|\n/);
    }
  });
});
