// The settingsCard tip primitive: an optional `tip` turns the card's label
// into a row with a focusable info button whose tooltip is keyboard-reachable
// — aria-describedby links the tip, and the global :focus-visible outline
// plus the hover/focus CSS rule reveal it. Native title= never shows on
// keyboard focus, which is what this primitive replaces. These tests pin the
// markup and aria wiring; the visual reveal is proven by the settings drill
// captures (happy-dom does not resolve :focus-visible).

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { settingsCard } from "./_internal.js";

const baseCard = { label: "Text size", desc: "Short line.", control: "<output>100%</output>" };

describe("settingsCard tip primitive", () => {
  it("renders the info affordance and linked tooltip when tip is set", () => {
    const html = settingsCard({ ...baseCard, tip: "The full story." });
    expect(html).toContain('class="setting-info"');
    expect(html).toContain('aria-describedby="setting-tip-text-size"');
    expect(html).toContain('aria-label="About Text size"');
    expect(html).toContain('id="setting-tip-text-size"');
    expect(html).toContain('role="tooltip"');
    expect(html).toContain("The full story.");
    // The visible desc stays a real <small>; the tip adds detail beside it.
    expect(html).toContain("<small>Short line.</small>");
    expect(html).toContain("<output>100%</output>");
  });

  it("hides the tip from pointer events until revealed (screen readers still get it via aria-describedby)", () => {
    // The markup contract the CSS keys off: the tip is a child of the
    // focusable button, so hover and :focus-visible share one reveal rule.
    const html = settingsCard({ ...baseCard, tip: "Detail." });
    const button = html.match(/<button type="button" class="setting-info"[^>]*>([\s\S]*?)<\/button>/)[1];
    expect(button).toContain('class="setting-tip"');
    expect(button).toContain('aria-hidden="true"');
  });

  it("renders the plain label when no tip is set (unchanged markup)", () => {
    const html = settingsCard(baseCard);
    expect(html).not.toContain("setting-info");
    expect(html).not.toContain("setting-label-row");
    expect(html).toContain("<strong>Text size</strong>");
    expect(html).toContain("<small>Short line.</small>");
  });

  it("derives a stable slug id from any label (morphdom diffs by attributes)", () => {
    const html = settingsCard({ ...baseCard, label: "Data & retention", tip: "Keep forever means zero." });
    expect(html).toContain('id="setting-tip-data-retention"');
    expect(html).toContain('aria-describedby="setting-tip-data-retention"');
  });

  it("escapes label and tip content", () => {
    const html = settingsCard({ ...baseCard, label: 'Weird "<label>"', tip: "<script>alert(1)</script> not really" });
    expect(html).not.toContain("<script>alert(1)</script>");
    expect(html).toContain("&lt;script&gt;");
    expect(html).not.toContain('"<label>"');
  });
});

describe("tip content contract", () => {
  // A tip may only ADD information its row does not already show: the label
  // and desc are always visible, so a tooltip that restates them reads as
  // Duplicated text (operator complaint). The audited tips are
  // pinned verbatim, the removed restatements are blocked from coming back,
  // and a brevity cap keeps future tips additive — a long tip is how
  // restatement sneaks in.
  const providersSource = readFileSync("src/render/providers.js", "utf8");
  const tips = [...providersSource.matchAll(/tip: "((?:[^"\\]|\\.)*)"/g)].map((m) => m[1]);

  it("pins the audited tips verbatim", () => {
    const pinned = [
      "Orange is the OxAgent ox.", // Accent color — already additive, unchanged
      "Built-ins are Monokai under dark and its light twin under light", // Code theme
      "Range 50%–200%.", // Text size keeps its range, drops the desc's ⌘ keys
      "A spawned app's audio — Simulator, a script — belongs to that process, not to this switch.", // Mute
      "The size line's reclaimable share is what the next vacuum frees.", // Data & retention
      "Standard's 20px grade costs the compositor less while streams scroll beneath it.", // Rich blur
      "Off collapses rows behind their human labels, with the raw tool name always visible as a badge.", // Verbose tool rows
      "The fold row carries a count, the summed diff stat, and any failures — a fold never hides a failure.", // Group tool rows (contract phrase verbatim)
      "The chat header's panel toggle → Open a tab opens it manually too.", // Canvas panel
      "The window is unpinned — close or pin it freely.", // Progress HUD
    ];
    for (const fragment of pinned) {
      expect(tips.some((tip) => tip.includes(fragment)), `missing pin: ${fragment}`).toBe(true);
    }
  });

  it("carries no clause its row already shows (no restated desc text)", () => {
    const forbidden = [
      "with your accent as the primary ink", // Code theme desc: "OxAgent follows your accent."
      "⌘", // Text size desc already ends with the ⌘ shortcut keys
      "outside the window", // Mute desc: "outside this window only"
      "Swept at startup and on the interval", // visible as the sweep-interval row label
      "Archived sessions keep their transcripts", // Data & retention desc: "kept until you set an archived-session limit"
      "40px glass", // Rich blur desc: "40px glass on floating panels"
      "failed calls still auto-open", // Verbose desc: "failures always expand"
      "Explore folds reads/searches", // Group desc: "Fold consecutive reads/searches and edits"
      "tabs are still recorded", // Canvas desc: "Tabs stay recorded"
      "Off closes the Canvas tab immediately", // Canvas desc: "Off closes it at once"
      "opens only from the plan strip", // Progress desc: "Off opens it only from Todos"
    ];
    for (const fragment of forbidden) {
      expect(tips.some((tip) => tip.includes(fragment)), `restated clause still present: ${fragment}`).toBe(false);
    }
  });

  it("keeps every tip within 30 words (brevity keeps tips additive)", () => {
    for (const tip of tips) {
      const words = tip.split(/\s+/).filter(Boolean).length;
      expect(words, `${tip.slice(0, 40)}… is ${words} words`).toBeLessThanOrEqual(30);
    }
  });
});
