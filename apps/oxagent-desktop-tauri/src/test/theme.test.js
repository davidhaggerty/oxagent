import { describe, it, expect, beforeEach } from "vitest";

const { state, applyTheme, resolvedTheme } = await import("../state.js");

describe("applyTheme", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("sets the data-theme attribute on the document root", () => {
    applyTheme("light");
    expect(document.documentElement.dataset.theme).toBe("light");
    applyTheme("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("persists the theme to localStorage", () => {
    applyTheme("light");
    expect(localStorage.getItem("oxagent.theme")).toBe("light");
  });

  it("updates state.theme", () => {
    applyTheme("light");
    expect(state.theme).toBe("light");
    applyTheme("dark");
    expect(state.theme).toBe("dark");
  });

  it("defaults to dark at module init when no stored preference", () => {
    // state.js reads `localStorage.getItem("oxagent.theme") || "dark"` at module
    // init, then calls applyTheme() to persist it. The setup polyfill installs
    // an empty store before this module loads, so the init run must have
    // resolved the theme to "dark" and written it back.
    expect(state.theme).toBe("dark");
  });

  it("falls back to current state.theme when called with no argument", () => {
    state.theme = "dark";
    applyTheme();
    expect(state.theme).toBe("dark");
    expect(localStorage.getItem("oxagent.theme")).toBe("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });
});

describe("applyTheme system preference", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("persists 'system' while stamping the resolved appearance", () => {
    // Pin the media query (happy-dom's default preference differs from the
    // stub) — the contract under test is that the STORED value stays "system"
    // while data-theme carries a concrete resolved rung.
    const real = window.matchMedia;
    window.matchMedia = (q) => ({ matches: false, addEventListener() {} });
    applyTheme("system");
    expect(state.theme).toBe("system");
    expect(localStorage.getItem("oxagent.theme")).toBe("system");
    expect(document.documentElement.dataset.theme).toBe("dark");
    window.matchMedia = real;
    applyTheme("dark");
  });

  it("resolves 'system' through prefers-color-scheme when the DOM reports it", () => {
    const real = window.matchMedia;
    window.matchMedia = (q) => ({ matches: q.includes("light"), addEventListener() {} });
    expect(resolvedTheme("system")).toBe("light");
    applyTheme("system");
    expect(document.documentElement.dataset.theme).toBe("light");
    window.matchMedia = real;
    applyTheme("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("passes explicit preferences through unchanged", () => {
    expect(resolvedTheme("light")).toBe("light");
    expect(resolvedTheme("dark")).toBe("dark");
  });
});

// A11y contrast contract for the light-theme "ink" variables (ux-loop cycle
// 20, lens 5 — audit D19). The codebase darkens a base semantic color and
// exposes an *-ink twin for text on tinted surfaces (--accent-ink, --bad-ink,
// --good-ink). This test recomputes the blended tint + WCAG ratio from the
// ACTUAL stylesheet values and pins the ≥ 4.5:1 contract — the measurement
// that caught the rail item (3.08:1) and the diff-add cells (3.59:1).
describe("light-theme ink contrast (AA)", () => {
  const { readFileSync } = require("node:fs");
  const { join, dirname } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const light = css.match(/\[data-theme="light"\] \{([^}]*)\}/)[1];
  const hex = (name) => {
    const m = light.match(new RegExp(`--${name}:\\s*#([0-9a-f]{6})`));
    return m ? m[1] : null;
  };
  const rgba = (name) => {
    const m = light.match(new RegExp(`--${name}:\\s*rgba\\((\\d+),\\s*(\\d+),\\s*(\\d+),\\s*([0-9.]+)\\)`));
    return m ? { r: +m[1], g: +m[2], b: +m[3], a: +m[4] } : null;
  };
  const lum = (h) => {
    const c = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255)
      .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const ratio = (fg, bg) => {
    const l1 = lum(fg), l2 = lum(bg);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  };
  const blend = (fg, a, bg) => {
    const f = [0, 2, 4].map((i) => parseInt(fg.slice(i, i + 2), 16));
    const b = [0, 2, 4].map((i) => parseInt(bg.slice(i, i + 2), 16));
    return f.map((v, i) => Math.round(v * a + b[i] * (1 - a)).toString(16).padStart(2, "0")).join("");
  };
  const bg = hex("bg");
  // The diff-add tint is color-mix(--good 8%, transparent) over the page bg.
  const addTint = blend(hex("good"), 0.08, bg);
  const railSoft = rgba("accent-soft");
  const railTint = [railSoft.r, railSoft.g, railSoft.b]
    .map((v, i) => Math.round(v * railSoft.a + parseInt(bg.slice(i * 2, i * 2 + 2), 16) * (1 - railSoft.a))
      .toString(16).padStart(2, "0")).join("");

  it("the rail active item's ink clears 4.5:1 on its soft tint", () => {
    expect(ratio(hex("accent-ink"), railTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("the diff-add ink clears 4.5:1 on the 8% green tint", () => {
    expect(ratio(hex("good-ink"), addTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("the task-chip inks clear 4.5:1 on the 10% semantic tints", () => {
    // 11px mono chips: --good measured 3.50:1, --warn 3.26:1;
    // Adds the bad chip (-bad was 4.52:1, borderline).
    const goodChipTint = blend(hex("good"), 0.1, bg);
    const warnChipTint = blend(hex("warn"), 0.1, bg);
    const badChipTint = blend(hex("bad"), 0.1, bg);
    expect(ratio(hex("good-ink"), goodChipTint)).toBeGreaterThanOrEqual(4.5);
    expect(ratio(hex("warn-ink"), warnChipTint)).toBeGreaterThanOrEqual(4.5);
    expect(ratio(hex("bad-ink"), badChipTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("the warn ink clears 4.5:1 on the page background (warn text surfaces)", () => {
    // Context-meter high label, pending counters (10.5px), metric/task-result
    // warn, the Auto summary "Failed" status. --warn measured 3.64:1.
    expect(ratio(hex("warn-ink"), bg)).toBeGreaterThanOrEqual(4.5);
  });

  it("the ok/success green clears 4.5:1 on the light page background", () => {
    // Router summary "Completed", small-brain badges, rebuild pill. Was an
    // Undefined var() fallback (#4ade80) at 1.74:1.
    expect(hex("ok")).not.toBeNull();
    expect(ratio(hex("ok"), bg)).toBeGreaterThanOrEqual(4.5);
  });

  it("the good ink clears 4.5:1 on plain cards", () => {
    // Scorecard/run-card "passed" text, comparison-table .pass, plan counts,
    // toasts, diff additions: --good measured 3.94:1 on the card surface —
    // under AA for small text. The sweep moved every text surface to
    // --good-ink (5.50:1 on bg, 4.89:1 on the tints).
    expect(ratio(hex("good-ink"), bg)).toBeGreaterThanOrEqual(4.5);
  });

  it("the base colors still fail on the same tints (the inks are load-bearing)", () => {
    expect(ratio(hex("accent"), railTint)).toBeLessThan(4.5);
    expect(ratio(hex("good"), addTint)).toBeLessThan(4.5);
  });

  it("the swarm-children badge uses the deep ink on its soft tint", () => {
    // The badge's light-theme rule pins color: var(--accent-ink) — accent-bright
    // measured under 4.5:1 on the soft tint over the rail panel (axe hit).
    expect(css).toMatch(/\[data-theme="light"\] \.swarm-children-badge \{ color: var\(--accent-ink\); \}/);
    expect(ratio(hex("accent-ink"), railTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("the idle swarm badge's muted ink still clears 4.5:1 in light theme", () => {
    // Dimming a finished swarm's badge to history must not dim it into an
    // accessibility miss: the idle modifier pins var(--muted) (the same ink
    // the footer/version surfaces clear with) and the light override re-pins
    // it against the light panel.
    expect(css).toMatch(/\.swarm-children-badge--idle \{ color: var\(--muted\);/);
    expect(css).toMatch(/\[data-theme="light"\] \.swarm-children-badge--idle \{ color: var\(--muted\); \}/);
    expect(ratio(hex("muted"), railTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("the footer version chip is not opacity-dimmed in light theme", () => {
    // opacity is paint-time alpha: muted at 0.85 over the light panel was
    // ~4.3:1 app-wide. The light override must pin full opacity.
    expect(css).toMatch(/\[data-theme="light"\] \.app-footer \.version \{ opacity: 1; \}/);
    const panel = hex("panel");
    if (panel) expect(ratio(hex("muted"), panel)).toBeGreaterThanOrEqual(4.5);
  });

  it("the scorecard completion-count ink clears 4.5:1 on the legend tint", () => {
    // The legend sits on a 4% black tint over --panel; light --gold-bright
    // measured ~4.3:1 there (the axe <b>121</b> hit). The light override
    // pins --muted; assert it clears AA on that exact blended backdrop.
    expect(css).toMatch(/\[data-theme="light"\] \.token-pie-legend \.completion b \{ color: var\(--muted\); \}/);
    const panel = hex("panel") || bg;
    const legendTint = blend("000000", 0.04, panel);
    expect(ratio(hex("muted"), legendTint)).toBeGreaterThanOrEqual(4.5);
  });
});

// Rail typography hierarchy (sleek restyle): the project-group header is a
// DeepSeek-style folder row — 13px/500 sans in the primary text color, count
// in faint 11px — replacing the old mono-caps 11px label (D16).
describe("rail group-label typography hierarchy", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const rule = css.match(/\.provider-group-label \{([^}]*)\}/)[1];

  it("does not use font: inherit (the D16 inversion)", () => {
    // Match the declaration only (the rule's comment quotes the old value).
    expect(rule).not.toMatch(/font:\s*inherit\s*;/);
  });

  it("reads as a folder row: 13px/500 sans in the primary text color", () => {
    expect(rule).toMatch(/font-size:\s*13px/);
    expect(rule).toMatch(/font-weight:\s*500/);
    expect(rule).toMatch(/color:\s*var\(--text\)/);
  });

  it("pins the count small in faint 11px", () => {
    const small = css.match(/\.provider-group-label small \{([^}]*)\}/)[1];
    expect(small).toMatch(/font-size:\s*11px/);
    expect(small).toMatch(/color:\s*var\(--faint\)/);
  });

  it("carries no dead .group-mode-toggle CSS or its stale comment (D21)", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).not.toMatch(/group-mode-toggle/);
    expect(css).not.toMatch(/group-mode-btn/);
  });

  it("run-card titles truncate with an ellipsis like the definition titles", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.run-title strong \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/text-overflow:\s*ellipsis/);
    expect(rule[1]).toMatch(/min-width:\s*0/);
  });

  it("the chat title truncates with an ellipsis", () => {
    // A long renamed thread must not wrap and push the composer down — the
    // Rail and bubbles truncate; the header title now does too (
    // pattern), with the full title on the h2's title attribute.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.chat-title \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/text-overflow:\s*ellipsis/);
    expect(rule[1]).toMatch(/white-space:\s*nowrap/);
  });

  it("transcript attachment chips truncate with an ellipsis", () => {
    // A long basename must not wrap inside the pill and stretch the bubble —
    // the full name rides in the chip's title (#491), so truncation loses
    // nothing.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.message-attachments span \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/text-overflow:\s*ellipsis/);
    expect(rule[1]).toMatch(/white-space:\s*nowrap/);
    expect(rule[1]).toMatch(/max-width:/);
  });

  it("the fleet chip's dot shifts with fleet health", () => {
    // The fleet chip must read at a glance: the dot + ink follow the
    // conn-chip's ok/warn/bad pattern instead of a static accent dot.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const ok = css.match(/\.app-footer \.fleet-chip\.ok \.dot \{([^}]*)\}/);
    const warn = css.match(/\.app-footer \.fleet-chip\.warn \.dot \{([^}]*)\}/);
    const bad = css.match(/\.app-footer \.fleet-chip\.bad \.dot \{([^}]*)\}/);
    expect(ok).not.toBeNull();
    expect(ok[1]).toMatch(/background:\s*var\(--good\)/);
    expect(warn).not.toBeNull();
    expect(warn[1]).toMatch(/background:\s*var\(--warn\)/);
    expect(bad).not.toBeNull();
    expect(bad[1]).toMatch(/background:\s*var\(--bad\)/);
    // The base accent glow must not leak onto the bad dot (red dot, blue glow).
    expect(bad[1]).toMatch(/box-shadow:\s*none/);
  });

  it("the fleet chip's ink follows the ok/warn/bad state", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const ok = css.match(/\.app-footer \.fleet-chip\.ok \{([^}]*)\}/);
    const warn = css.match(/\.app-footer \.fleet-chip\.warn \{([^}]*)\}/);
    const bad = css.match(/\.app-footer \.fleet-chip\.bad \{([^}]*)\}/);
    expect(ok[1]).toMatch(/color:\s*var\(--good-ink\)/);
    expect(warn[1]).toMatch(/color:\s*var\(--warn-ink\)/);
    expect(bad[1]).toMatch(/color:\s*var\(--bad-ink\)/);
    expect(bad[1]).toMatch(/border-color:\s*color-mix\(in srgb, var\(--bad\) 30%, transparent\)/);
  });

  it("the bubble model label truncates like the run titles", () => {
    // A long model id must not wrap the message head — the #483 truncation
    // family, with the full id on the span's title.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.message-model \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/text-overflow:\s*ellipsis/);
    expect(rule[1]).toMatch(/white-space:\s*nowrap/);
    expect(rule[1]).toMatch(/max-width:/);
    expect(rule[1]).toMatch(/overflow:\s*hidden/);
  });

  it("the fleet-chip hover affordance is state-scoped, not dead", () => {
    // Every fleet chip carries exactly one state class; the old bare
    // `.fleet-chip:hover` (equal specificity, earlier source) never applied —
    // its color was dead and the border-glow lost on bad chips.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).not.toMatch(/\.fleet-chip:hover \{/);
    const okWarn = css.match(/\.app-footer \.fleet-chip\.ok:hover, \.app-footer \.fleet-chip\.warn:hover \{([^}]*)\}/);
    const bad = css.match(/\.app-footer \.fleet-chip\.bad:hover \{([^}]*)\}/);
    expect(okWarn).not.toBeNull();
    expect(okWarn[1]).toMatch(/border-color:\s*var\(--border-glow\)/);
    expect(bad).not.toBeNull();
    expect(bad[1]).toMatch(/border-color:\s*color-mix\(in srgb, var\(--bad\) 45%, transparent\)/);
  });

  it("a queued draft highlights the composer instead of growing a list", () => {
    // The queued words stay in the composer, so the state is a highlight on
    // the box plus a one-line chip — a growing list is what displaced the
    // input in the first place.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const field = css.match(/\.composer-field\.is-queued \{([^}]*)\}/m);
    expect(field).not.toBeNull();
    expect(field[1]).toMatch(/border-color:/);
    expect(css).toMatch(/\.composer-highlight\.is-queued \{/);
    expect(css).toMatch(/^\.queued-chip \{/m);
  });

  it("the By-model rows wrap the model name and never squeeze the counts (C1)", () => {
    // Truncated the name span; the operator-reported garble (rigid
    // stats span + nowrap id inside a 280px-min window) superseded it: the
    // id owns its line and wraps — never ellipsized to nothing — and the
    // tokens ride a non-growing span so no width can squeeze them.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const name = css.match(/\.ctxw-model-name \{([^}]*)\}/);
    expect(name).not.toBeNull();
    expect(name[1]).toMatch(/overflow-wrap:\s*anywhere/);
    expect(name[1]).toMatch(/min-width:\s*0/);
    const tokens = css.match(/\.ctxw-model-tokens \{([^}]*)\}/);
    expect(tokens).not.toBeNull();
    expect(tokens[1]).toMatch(/flex:\s*none/);
    expect(tokens[1]).toMatch(/font-variant-numeric:\s*tabular-nums/);
  });


  it("the explorer error row stacks its visible message beneath the button", () => {
    // The disabled error button's title is browser-suppressed, so the failure
    // message must be text in the tree. The row must stack (column), not sit
    // beside the button in the default inline flex row.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const stack = css.match(/\.explorer-entry--error \{([^}]*)\}/);
    expect(stack).not.toBeNull();
    expect(stack[1]).toMatch(/flex-direction:\s*column/);
    const msg = css.match(/\.explorer-entry-error-msg \{([^}]*)\}/);
    expect(msg).not.toBeNull();
    expect(msg[1]).toMatch(/color:\s*var\(--bad-ink\)/);
    expect(msg[1]).toMatch(/text-overflow:\s*ellipsis/);
    expect(msg[1]).toMatch(/white-space:\s*nowrap/);
  });

  it("the memory Clear gate reason is styled as visible text, not a hover-only title", () => {
    // Same suppressed-title root as the compact gate reason (#547): the
    // disabled Clear… button's title never shows, so the reason must be a
    // visible span with the faint note styling.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.memory-foot-reason \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/color:\s*var\(--faint\)/);
    expect(rule[1]).toMatch(/white-space:\s*nowrap/);
  });

  it("the wizard Select-All-Healthy gate reason is styled as visible text, not a hover-only title", () => {
    // With every provider offline the button disables and its title tooltip is
    // browser-suppressed — the reason must be a visible span in the row.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.wizard-select-all-reason \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/color:\s*var\(--faint\)/);
    expect(rule[1]).toMatch(/white-space:\s*nowrap/);
  });

  it("the analytics footnote is styled as a visible legend, not a hover-only title", () => {
    // The reported-reasoning asterisk's meaning must be text under the table,
    // not just a cell tooltip. The footnote rule must stay a standalone
    // declaration with the muted note styling.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.analytics-footnote \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/color:\s*var\(--faint\)/);
    expect(rule[1]).toMatch(/font-size:\s*11px/);
  });

  it("the streaming usage line is styled as a muted caption, not competing with the answer", () => {
    // The per-run usage line under the live bubble must read as secondary
    // (faint ink, small) and keep tabular numerals for aligned counts.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const rule = css.match(/\.streaming-usage \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/color:\s*var\(--faint\)/);
    expect(rule[1]).toMatch(/font-size:\s*11px/);
    expect(rule[1]).toMatch(/tabular-nums/);
  });
});

// Touch-device kebab reveal: the rail kebab is
// hover/focus-revealed — on touch devices there is no hover, so every
// non-active row would show nothing. The (hover: none) media query must
// always show the icon.
describe("rail kebab touch reveal", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  // Capture every (hover: none) block by content, not index — new blocks land
  // wherever their section lives in the stylesheet.
  const blocks = [...css.matchAll(/@media \(hover: none\) \{([\s\S]*?)\n\}/g)].map((m) => m[1]);

  it("always shows the kebab when the primary input cannot hover", () => {
    expect(blocks.some((b) => b.match(/\.thread-card-kebab \.icon/) && b.match(/opacity:\s*1/))).toBe(true);
  });

  it("shows the project-group action cluster at full strength on touch too", () => {
    // Group actions (pin / kebab / new-thread-here) dim until hover/focus on
    // pointer devices — touch has neither, so its media block must restore
    // them to full opacity.
    expect(blocks.some((b) => b.includes(".provider-group-actions"))).toBe(true);
    const base = css.match(/\.provider-group-actions \{([^}]*)\}/);
    expect(base).not.toBeNull();
    // Dimmed by default, never fully hidden: opacity keeps the buttons in the
    // tab order and :focus-within lights them up.
    expect(base[1]).toMatch(/opacity:\s*0\.4/);
    expect(css).toMatch(/\.provider-group-head:focus-within \.provider-group-actions/);
  });
});

// Tool-identity hues: the tc-id glyph's family token
// must clear the 3:1 non-text UI bar on the tool-call surface in BOTH themes,
// measured from the actual stylesheet values — an identity hue that melts
// into the row is a row that can't say what it is. The MCP sub-palette slots
// are pinned by the same bar (a server's hashed slot is whichever it is; all
// ten must pass).
// A11y contrast contract for the primary-button fill (settings-ux cycles
// 31–32). The primary submit carries white ink on an accent fill, and axe
// applies the WCAG 1.4.3 TEXT bar (4.5:1) to the button label — the old
// comments cited the 3:1 UI-component bar, under which every accent family
// shipped a failing fill (dark base 3.27:1, blue 3.65:1, green's hardcoded
// #1f8f43 4.14:1, graphite's #7c7c82 4.15:1). The stylesheet now derives
// --accent-solid (the family accent mixed toward black at use time: 74% in
// dark, 82% in light, 55% for the too-luminous green family) and points
// --button-primary-fill/hover at it, so each family keeps its own hue.
// This block recomputes the blend + WCAG ratio from the ACTUAL stylesheet
// values for every family in both themes and pins fill and hover ≥ 4.5:1.
describe("accent-solid primary fills (AA)", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const block = (sel) => {
    const m = css.match(new RegExp(`${sel.replace(/[[]/g, "\\$&")} \\{([^}]*)\\}`));
    return m ? m[1] : null;
  };
  const hexIn = (text, name) => {
    const m = text && text.match(new RegExp(`--${name}:\\s*#([0-9a-fA-F]{6})`));
    return m ? m[1].toLowerCase() : null;
  };
  const lum = (hex) => {
    const c = [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
      .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const ratio = (fg, bgHex) => {
    const l1 = lum(fg), l2 = lum(bgHex);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  };
  const mixBlack = (hex, p) => {
    const n = parseInt(hex, 16);
    const f = (v) => Math.round((v * p)).toString(16).padStart(2, "0");
    return f(n >> 16) + f((n >> 8) & 255) + f(n & 255);
  };
  const mixWhite = (hex, p) => {
    const n = parseInt(hex, 16);
    const f = (v) => Math.round(v * p + 255 * (1 - p)).toString(16).padStart(2, "0");
    return f(n >> 16) + f((n >> 8) & 255) + f(n & 255);
  };
  // Per-theme derivation strength, mirrored from the stylesheet comments.
  const DARK_PCT = 0.74;
  const LIGHT_PCT = 0.82;
  const HOVER_KEEP = 0.96;
  // Families whose accent is too luminous for the standard dark mix (green
  // measured 3.60:1 at 74%) carry their own --accent-solid override with a
  // deeper mix — pinned here per family.
  const FAMILY_PCT = { green: 0.55, graphite: DARK_PCT };
  const rootBlock = block(":root");
  const lightBlock = block('[data-theme="light"]');
  const familyBlock = (name) => block(`[data-accent="${name}"]`);
  const lightFamilyBlock = (name) =>
    block(`[data-theme="light"][data-accent="${name}"]`);

  it("the primary fill and hover tokens derive from --accent-solid in both themes", () => {
    for (const [label, text] of [["dark :root", rootBlock], ["light", lightBlock]]) {
      expect(text, `${label} block exists`).not.toBeNull();
      expect(text).toMatch(/--button-primary-fill: var\(--accent-solid\);/);
      expect(text).toMatch(
        new RegExp(`--button-primary-hover: color-mix\\(in srgb, var\\(--accent-solid\\) ${(HOVER_KEEP * 100).toFixed(0)}%, #ffffff\\);`),
      );
    }
    expect(rootBlock).toMatch(/--accent-solid: color-mix\(in srgb, var\(--accent\) 74%, #000000\);/);
    expect(lightBlock).toMatch(/--accent-solid: color-mix\(in srgb, var\(--accent\) 82%, #000000\);/);
  });

  it("the base accents' derived fills clear 4.5:1 with white ink, fill and hover", () => {
    for (const [label, text, pct] of [
      ["dark base", rootBlock, DARK_PCT],
      ["light base", lightBlock, LIGHT_PCT],
    ]) {
      const accent = hexIn(text, "accent");
      expect(accent, `${label} accent`).not.toBeNull();
      const solid = mixBlack(accent, pct);
      const hover = mixWhite(solid, HOVER_KEEP);
      expect(ratio("ffffff", solid), `${label} solid ${solid}`).toBeGreaterThanOrEqual(4.5);
      expect(ratio("ffffff", hover), `${label} hover ${hover}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it.each([
    ["blue", DARK_PCT, LIGHT_PCT],
    ["purple", DARK_PCT, LIGHT_PCT],
    ["pink", DARK_PCT, LIGHT_PCT],
    ["red", DARK_PCT, LIGHT_PCT],
    ["graphite", FAMILY_PCT.graphite, LIGHT_PCT],
  ])("the %s family's derived fills clear 4.5:1 in both themes", (name, darkPct, lightPct) => {
    const darkText = familyBlock(name);
    const lightText = lightFamilyBlock(name);
    expect(darkText, `${name} dark block exists`).not.toBeNull();
    expect(lightText, `${name} light block exists`).not.toBeNull();
    // The hardcoded per-family fills are gone — the derivation replaces them
    // (graphite needs no override of its own; the shared dark mix clears).
    expect(darkText).not.toMatch(/--button-primary-fill: #/);
    for (const [label, text, pct] of [["dark", darkText, darkPct], ["light", lightText, lightPct]]) {
      const accent = hexIn(text, "accent");
      expect(accent, `${name} ${label} accent`).not.toBeNull();
      const solid = mixBlack(accent, pct);
      const hover = mixWhite(solid, HOVER_KEEP);
      expect(ratio("ffffff", solid), `${name} ${label} solid ${solid}`).toBeGreaterThanOrEqual(4.5);
      expect(ratio("ffffff", hover), `${name} ${label} hover ${hover}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("the green family's deeper derivation clears 4.5:1 in both themes", () => {
    const darkText = familyBlock("green");
    const lightText = lightFamilyBlock("green");
    expect(darkText, "green dark block exists").not.toBeNull();
    expect(lightText, "green light block exists").not.toBeNull();
    // The hardcoded #1f8f43 fill (4.14:1) is replaced by the family override.
    expect(darkText).toMatch(/--accent-solid: color-mix\(in srgb, var\(--accent\) 55%, #000000\);/);
    expect(darkText).not.toMatch(/--button-primary-fill: #/);
    for (const [label, text, pct] of [["dark", darkText, 0.55], ["light", lightText, 0.55]]) {
      const accent = hexIn(text, "accent");
      expect(accent, `green ${label} accent`).not.toBeNull();
      const solid = mixBlack(accent, pct);
      const hover = mixWhite(solid, HOVER_KEEP);
      expect(ratio("ffffff", solid), `green ${label} solid ${solid}`).toBeGreaterThanOrEqual(4.5);
      expect(ratio("ffffff", hover), `green ${label} hover ${hover}`).toBeGreaterThanOrEqual(4.5);
    }
  });
});

describe("forced-colors selection contract", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  // The Settings modal conveys selection on segments and tabs with an
  // accent-tinted fill (var(--tab-active)) plus a drop shadow. Under
  // forced-colors both collapse to the flat system palette and the color
  // step (var(--text) vs var(--muted)) flattens to CanvasText, leaving the
  // selected row indistinguishable. System-color
  // fills do NOT rescue this: Chromium's forced palette maps Highlight and
  // SelectedItem onto ButtonFace white. The contract therefore demands
  // properties forced-colors never supervises — weight and underline.
  const forcedBlock = css.match(/@media \(forced-colors: active\) \{[\s\S]*?\n\}/);

  it("a forced-colors block exists", () => {
    expect(forcedBlock, "@media (forced-colors: active) block").not.toBeNull();
  });

  it("the selected segment re-conveys state without relying on fills", () => {
    expect(forcedBlock[0]).toMatch(/\.segment-control button\.active/);
    expect(forcedBlock[0]).toMatch(/font-weight:\s*700/);
    expect(forcedBlock[0]).toMatch(/underline/);
  });

  it("the selected settings tab re-conveys state without relying on fills", () => {
    expect(forcedBlock[0]).toMatch(/\.settings-tabs button\.is-active/);
    expect(forcedBlock[0]).toMatch(/underline/);
  });

  // The accent swatches and code-theme chips carry their pressed
  // cue as a border-color step, and the forced palette flattens every author
  // border color to CanvasText — pressed and rest paint identically. They
  // are round text-less controls, so weight and underline can't hold them;
  // the contract demands an outline (forced-colors preserves outline
  // geometry) in a system color, so the cue is presence, not color.
  it("the pressed accent swatch and code-theme chip re-convey state by outline presence", () => {
    expect(forcedBlock[0]).toMatch(/\.accent-swatch\[aria-pressed="true"\]/);
    expect(forcedBlock[0]).toMatch(/\.code-theme-chip\[aria-pressed="true"\]/);
    expect(forcedBlock[0]).toMatch(/outline:\s*2px solid CanvasText/);
  });
});

describe("tool-identity hue contrast", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const lum = (h) => {
    const c = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255)
      .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const ratio = (fg, bg) => {
    const l1 = lum(fg), l2 = lum(bg);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  };
  const hex = (block, name) => {
    const m = block.match(new RegExp(`--${name}:\\s*#([0-9a-fA-F]{6})`));
    return m ? m[1] : null;
  };
  const dark = css.match(/:root \{([^}]*)\}/)[1];
  const light = css.match(/\[data-theme="light"\] \{([^}]*)\}/)[1];
  const FAMILIES = ["exec", "read", "grep", "glob", "media", "edit", "write",
    "patch", "skill", "plan", "web", "canvas", "ask", "meta", "memory",
    "checkpoint", "swarm", "bench", "context"];
  const MCP_SLOTS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
  const SKILL_SLOTS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

  it("every family hue is defined in both palettes", () => {
    for (const name of [...FAMILIES, ...MCP_SLOTS.map((n) => `mcp-${n}`), ...SKILL_SLOTS.map((n) => `skill-${n}`)]) {
      expect(hex(dark, `tool-${name}`), `dark --tool-${name}`).toBeTruthy();
      expect(hex(light, `tool-${name}`), `light --tool-${name}`).toBeTruthy();
    }
  });

  it("family hues clear 3:1 on the dark card surface", () => {
    const card = hex(dark, "card");
    for (const name of FAMILIES) {
      expect(ratio(hex(dark, `tool-${name}`), card)).toBeGreaterThanOrEqual(3);
    }
  });

  it("family hues clear 3:1 on the light card surface", () => {
    const card = hex(light, "card");
    for (const name of FAMILIES) {
      expect(ratio(hex(light, `tool-${name}`), card)).toBeGreaterThanOrEqual(3);
    }
  });

  it("every MCP slot clears 3:1 on both card surfaces", () => {
    for (const n of MCP_SLOTS) {
      expect(ratio(hex(dark, `tool-mcp-${n}`), hex(dark, "card"))).toBeGreaterThanOrEqual(3);
      expect(ratio(hex(light, `tool-mcp-${n}`), hex(light, "card"))).toBeGreaterThanOrEqual(3);
    }
  });

  it("every skill slot clears 3:1 on both card surfaces", () => {
    for (const n of SKILL_SLOTS) {
      expect(ratio(hex(dark, `tool-skill-${n}`), hex(dark, "card"))).toBeGreaterThanOrEqual(3);
      expect(ratio(hex(light, `tool-skill-${n}`), hex(light, "card"))).toBeGreaterThanOrEqual(3);
    }
  });
});

// The analytics activity calendar wears the operator's accent: the squares
// ("grid") and the bubbles ("bubble" variant) are both `.usage-heat-cell`,
// so one class ladder covers the two shapes. Level intensity stays an opacity
// ladder over a single hue, which is what makes five buckets read on both
// theme halves.
describe("usage heat calendar follows the accent", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const levelBody = (level) => {
    const match = css.match(new RegExp(`\\.usage-heat-cell\\.heat-l${level}\\s*\\{([^}]*)\\}`));
    return match ? match[1] : null;
  };

  it("every intensity level fills with the accent token", () => {
    for (const level of [1, 2, 3, 4]) {
      expect(levelBody(level), `heat-l${level}`).toContain("fill: var(--accent)");
    }
  });

  it("intensity climbs as a strictly ascending opacity ladder", () => {
    const opacities = [1, 2, 3, 4].map((level) => Number(levelBody(level).match(/opacity:\s*([0-9.]+)/)[1]));
    expect(opacities).toEqual([...opacities].sort((a, b) => a - b));
    expect(new Set(opacities).size).toBe(opacities.length);
  });

  it("level 0 keeps the neutral track so empty days stay quiet", () => {
    expect(css).toMatch(/\.usage-heat-cell \{ fill: var\(--border-soft\); \}/);
  });

  it("no heat-cell rule hardcodes a color or borrows a status hue", () => {
    const bodies = [...css.matchAll(/\.usage-heat-cell[^{]*\{([^}]*)\}/g)].map((match) => match[1]);
    expect(bodies.length).toBeGreaterThanOrEqual(6);
    for (const body of bodies) {
      expect(body).not.toMatch(/#[0-9a-f]{3,8}/i);
      expect(body).not.toMatch(/var\(--(good|bad|warn)\)/);
    }
  });
});

// The context breakdown's five categories are ONE accent hue at five descending
// strengths. Donut slices and legend dots share these tokens, so the chart and
// its legend cannot drift, and no slice is a fixed hue sitting beside the accent
// the operator chose.
describe("context breakdown follows the accent", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  const CATEGORIES = ["system", "conversation", "reasoning", "tools", "briefs"];
  const catBody = (name) => {
    const all = [...css.matchAll(new RegExp(`--cat-${name}:\\s*([^;]+);`, "g"))].map((m) => m[1].trim());
    // Exactly one declaration: a second (light-theme) twin is how the old fixed
    // palette stayed in step by hand, and is exactly what drifts.
    expect(all.length, `--cat-${name} declared once`).toBe(1);
    return all[0];
  };

  it("the top slice is the accent itself, the rest are accent strengths", () => {
    expect(catBody("system")).toBe("var(--accent)");
    const strengths = CATEGORIES.slice(1).map((name) => {
      const m = catBody(name).match(/^color-mix\(in srgb, var\(--accent\) (\d+)%, transparent\)$/);
      expect(m, `--cat-${name} is an accent strength`).not.toBeNull();
      return Number(m[1]);
    });
    // Strictly descending, so adjacent slices stay distinguishable.
    expect(strengths).toEqual([...strengths].sort((a, b) => b - a));
    expect(new Set(strengths).size).toBe(strengths.length);
    for (const strength of strengths) expect(strength).toBeLessThan(100);
  });

  it("no category hardcodes a color or borrows a status hue", () => {
    for (const name of CATEGORIES) {
      const value = catBody(name);
      expect(value).not.toMatch(/#[0-9a-f]{3,8}/i);
      expect(value).not.toMatch(/var\(--(good|bad|warn|ok)/);
    }
  });
});

// The three context rings (header meter, composer gauge, Command Center) read
// ONE fill token, and it is the accent in EVERY state. A state-tinted fill made
// a long, compacting thread's icon read as a wrong accent beside a fresh
// thread's — reported as "old chats aren't updating" — so the ≥80%/≥100% rung
// rides the mount's outline and the label ink, never the fill.
describe("context ring keeps the accent under pressure", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  it("declares the ring fill as the accent", () => {
    const rule = css.match(/\.context-ring \{([^}]*)\}/);
    expect(rule, ".context-ring rule exists").not.toBeNull();
    expect(rule[1]).toMatch(/--ring-fill:\s*var\(--accent\);/);
  });

  it("never lets a pressure state repaint the fill", () => {
    expect(css).not.toMatch(/is-(?:high|over)[^{]*\{[^}]*--ring-fill/);
  });

  it("carries the rung on the mount outline, where a hover cannot erase it", () => {
    expect(css).toMatch(/\.context-meter\.is-high, \.context-window-icon\.is-high \{ border-color: var\(--warn\); \}/);
    expect(css).toMatch(/\.context-meter\.is-over, \.context-window-icon\.is-over \{ border-color: var\(--bad\); \}/);
  });
});

// An accent family is a THEME, not just a hue: it re-anchors the status colors
// that would clash with it or collide with it. This measures every declared one
// from the stylesheet — the error ink on its own tint, the error fill on the
// page, the solid error against white ink, and the error's separation from the
// accent itself. A family whose status set is indistinguishable from its accent
// (the red family's --accent was literally the base error red) fails here rather
// than in the operator's lap.
describe("accent families pair their status colors (theme)", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  const FAMILIES = ["orange", "blue", "purple", "pink", "red", "green", "graphite"];
  const APPEARANCES = ["dark", "light"];
  const baseSelector = (appearance) => (appearance === "dark" ? ":root" : '[data-theme="light"]');
  const familySelector = (family, appearance) =>
    (appearance === "dark" ? "" : '[data-theme="light"]') + `[data-accent="${family}"]`;

  const bodyOf = (selector) => {
    const m = css.match(new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "\\s*\\{([^}]*)\\}"));
    return m ? m[1] : null;
  };
  const hexIn = (selector, name) => {
    const body = bodyOf(selector);
    const m = body && body.match(new RegExp(`--${name}:\\s*#([0-9a-f]{6})`));
    return m ? m[1] : null;
  };

  // What a family actually computes to, in cascade order. :root matches in BOTH
  // appearances (it is where --bad-solid lives), the light block overrides it,
  // then the family block — which is on <html> in both appearances — and
  // finally the family's appearance twin.
  const tokenOf = (family, appearance, name) => {
    const light = appearance === "light";
    const scopes = [
      ":root",
      ...(light ? ['[data-theme="light"]'] : []),
      `[data-accent="${family}"]`,
      ...(light ? [`[data-theme="light"][data-accent="${family}"]`] : []),
    ];
    let value = null;
    for (const selector of scopes) {
      const candidate = hexIn(selector, name);
      if (candidate) value = candidate;
    }
    return value;
  };

  const rgb = (h) => [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
  const lum = (h) => {
    const c = rgb(h).map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const ratio = (fg, bg) => {
    const l1 = lum(fg), l2 = lum(bg);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  };
  const blend = (fg, alpha, bg) => {
    const bgc = rgb(bg);
    return rgb(fg).map((v, i) => Math.round(v * alpha + bgc[i] * (1 - alpha)).toString(16).padStart(2, "0")).join("");
  };
  const hue = (h) => {
    const [r, g, b] = rgb(h).map((v) => v / 255);
    const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
    if (d === 0) return 0;
    const offset = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
    return (offset * 60 + 360) % 360;
  };
  const hueGap = (a, b) => {
    const d = Math.abs(hue(a) - hue(b)) % 360;
    return Math.min(d, 360 - d);
  };

  it("every family states its own error color, so none can inherit a mismatch", () => {
    // The base set IS the brand-orange theme's pairing; every other family
    // declares its own, in its own block.
    for (const family of FAMILIES.filter((f) => f !== "orange")) {
      for (const appearance of APPEARANCES) {
        for (const token of ["bad", "bad-ink"]) {
          expect(hexIn(familySelector(family, appearance), token), `${appearance}/${family} --${token}`).not.toBeNull();
        }
      }
    }
  });

  it("every family's error ink clears 4.5:1 on its own 10% tint", () => {
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const bad = tokenOf(family, appearance, "bad");
        const ink = tokenOf(family, appearance, "bad-ink");
        const bg = hexIn(baseSelector(appearance), "bg");
        expect(ratio(ink, blend(bad, 0.1, bg)), `${appearance}/${family} bad-ink #${ink} on the ${family} tint`)
          .toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("every family's error fill clears 3:1 on its page background", () => {
    // --bad paints 6-8px dots and borders as well as tint bases; the HIG
    // UI-component bar is 3:1.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const bad = tokenOf(family, appearance, "bad");
        const bg = hexIn(baseSelector(appearance), "bg");
        expect(ratio(bad, bg), `${appearance}/${family} --bad #${bad} on #${bg}`).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it("every family's solid error carries white ink at 4.5:1", () => {
    // --bad-solid backs the Stop and confirm buttons, which wear white text.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const solid = tokenOf(family, appearance, "bad-solid");
        expect(solid, `${appearance}/${family} --bad-solid`).not.toBeNull();
        expect(ratio("ffffff", solid), `${appearance}/${family} white on --bad-solid #${solid}`)
          .toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("no family's error reads as its own accent (≥20° of hue or ≥0.05 luminance)", () => {
    // Hue first; a pink or red accent cannot separate its error by hue at all,
    // so those families pay in tone instead.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const bad = tokenOf(family, appearance, "bad");
        const accent = tokenOf(family, appearance, "accent");
        const delta = Math.abs(lum(bad) - lum(accent));
        const gap = hueGap(bad, accent);
        expect(
          gap >= 20 || delta >= 0.05,
          `${appearance}/${family}: error #${bad} vs accent #${accent} — ${gap.toFixed(0)}° of hue, ${delta.toFixed(3)} luminance`,
        ).toBe(true);
      }
    }
  });

  it("a green accent moves success off its own hue", () => {
    // The base --good/--ok green is the same green as the green accent: an
    // unpaired set made a passed row read as a selected one. Both greens move
    // (--ok follows --good-ink, the house's deepest green).
    for (const appearance of APPEARANCES) {
      const accent = tokenOf("green", appearance, "accent");
      for (const token of ["good", "good-ink", "ok"]) {
        const value = tokenOf("green", appearance, token);
        expect(hueGap(value, accent), `${appearance}: --${token} #${value} vs accent #${accent}`)
          .toBeGreaterThanOrEqual(20);
      }
    }
  });

  it("every family's warn ink clears 4.5:1 on its own 10% tint", () => {
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const warn = tokenOf(family, appearance, "warn");
        const ink = tokenOf(family, appearance, "warn-ink");
        const bg = hexIn(baseSelector(appearance), "bg");
        expect(ratio(ink, blend(warn, 0.1, bg)), `${appearance}/${family} warn-ink #${ink} on the ${family} tint`)
          .toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("every family's warn ink clears 4.5:1 on its page background", () => {
    // --warn-ink carries 10-11px text: the context-meter high label, pending
    // counters, and a blocked loop's waiting pill on the board.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const ink = tokenOf(family, appearance, "warn-ink");
        const bg = hexIn(baseSelector(appearance), "bg");
        expect(ratio(ink, bg), `${appearance}/${family} warn-ink #${ink} on #${bg}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("every family's warn fill clears 3:1 on its page background", () => {
    // --warn fills UI components — a blocked loop's waiting pill — so it holds
    // the HIG 3:1 bar rather than the 4.5:1 text one.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const warn = tokenOf(family, appearance, "warn");
        const bg = hexIn(baseSelector(appearance), "bg");
        expect(ratio(warn, bg), `${appearance}/${family} --warn #${warn} on #${bg}`).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it("no family's warn reads as its own error", () => {
    // A caution the operator reads as a failure is worse than no caution. Same
    // separation rule the error/accent pair holds: hue first, tone otherwise.
    for (const family of FAMILIES) {
      for (const appearance of APPEARANCES) {
        const warn = tokenOf(family, appearance, "warn");
        const bad = tokenOf(family, appearance, "bad");
        const delta = Math.abs(lum(warn) - lum(bad));
        expect(hueGap(warn, bad) >= 20 || delta >= 0.05, `${appearance}/${family}: warn #${warn} vs bad #${bad}`)
          .toBe(true);
      }
    }
  });

  it("a purple accent moves warn off the house amber", () => {
    // Amber is the brand-orange theme's own caution, and every family inherits
    // it — a family states its own warn only when it has a reason to. Purple is
    // the one that does: the fixed amber sat opposite the accent as an
    // off-palette complement, so this family's caution stays ADJACENT to its
    // accent instead (≥20° clear of it, inside the theme's own hue) while
    // holding its distance from the rose error.
    for (const appearance of APPEARANCES) {
      const accent = tokenOf("purple", appearance, "accent");
      const warn = tokenOf("purple", appearance, "warn");
      const gapToAccent = hueGap(warn, accent);
      expect(gapToAccent, `${appearance}: --warn #${warn} vs accent #${accent}`).toBeGreaterThanOrEqual(20);
      expect(gapToAccent, `${appearance}: --warn #${warn} vs accent #${accent}`).toBeLessThanOrEqual(45);
      expect(hueGap(warn, "ff9f0a"), `${appearance}: --warn #${warn} is back on the house amber`)
        .toBeGreaterThanOrEqual(20);
    }
  });

  it("Increase Contrast still outranks the pairing", () => {
    // The preference exists to raise contrast, so its status re-anchors must
    // beat the aesthetic pairing. The dark half wins on source order (:root and
    // [data-accent] tie on specificity); the light half needs the explicit
    // [data-accent] attribute or it would lose on specificity and go missing.
    const media = css.match(/@media \(prefers-contrast: more\) \{([\s\S]*?)\n\}/);
    expect(media, "the prefers-contrast block exists").not.toBeNull();
    expect(media[1]).toContain("--bad-ink: #9d000f");
    expect(media[1]).toContain('[data-theme="light"][data-accent]');
  });
});

// Named code themes (Settings → Basic): every [data-code-theme] set is
// measured against ITS OWN surface, since a theme holds its palette in
// both UI appearances. Text-bearing tokens (keyword/type/string/attr/number/
// title) must clear 4.5:1 — they render at 12px mono; comment/meta carry the
// ≥3:1 identity bar the tool-identity family holds (italic 12px but never
// load-bearing). The token set must also stay pairwise distinct for
// keyword/string/number/title — the syntax-census drill asserts distinct
// COMPUTED colors per surface, and two collapsed tokens would read as a
// broken highlight rather than a theme choice.
//
// The oxagent set's keyword is intentionally NOT a fixed hex: it is the
// operator's accent (Monokai's pink slot). The set follows dark/light, so
// BOTH appearances are measured against the real per-accent values the
// stylesheet declares: the dark Monokai surface under the accent-bright
// values, and the light override's chrome surface under the light
// accent-bright twins (the override deliberately does NOT restate the
// keyword — the light twins are tuned for light backgrounds already).
describe("named code themes (contrast + distinctness)", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  // Anchored to line start: the light-appearance override composes its
  // selector ([data-theme="light"][data-code-theme="oxagent"]) and must not
  // register as a second oxagent set.
  const SET_RE = /(^|\n)\[data-code-theme="([a-z-]+)"\] \{([^}]*)\}/g;
  const sets = [...css.matchAll(SET_RE)].map(([, , id, body]) => ({ id, body }));
  const rawToken = (body, name) => body.match(new RegExp(`--code-${name}:\\s*([^;]+);`))?.[1]?.trim() ?? null;
  const hexToken = (body, name) => {
    const raw = rawToken(body, name);
    const m = raw?.match(/^#([0-9a-f]{6})$/);
    return m ? m[1] : null;
  };
  const lum = (h) => {
    const c = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255)
      .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const ratio = (fg, bg) => {
    const l1 = lum(fg), l2 = lum(bg);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  };
  // Every accent family the sheet declares, per appearance.
  const values = (selectorRe, prop) =>
    [...css.matchAll(selectorRe)]
      .map((m) => m[1]?.match(new RegExp(`--${prop}:\\s*#([0-9a-f]{6})`))?.[1])
      .filter(Boolean);
  const darkKeywordInks = [
    ...values(/(?:^|\n)\[data-accent="[a-z]+"\] \{([^}]*)\}/g, "accent-bright"),
    ...values(/(?:^|\n):root \{([^}]*)\}/g, "accent-bright"),
  ];
  const lightKeywordInks = [
    ...values(/\[data-theme="light"\]\[data-accent="[a-z]+"\] \{([^}]*)\}/g, "accent-bright"),
    ...values(/\[data-theme="light"\] \{([^}]*)\}/g, "accent-bright"),
  ];
  const lightChromeBody = css.match(/\[data-theme="light"\] \{([^}]*)\}/)?.[1] ?? "";
  const lightChromeSurface = lightChromeBody.match(/--bg-elevated:\s*#([0-9a-f]{6})/)?.[1] ?? null;
  const oxagent = sets.find((s) => s.id === "oxagent");
  const MONOKAI_SURFACE = "272822";
  const oxagentLightOverride = css.match(/\[data-theme="light"\]\[data-code-theme="oxagent"\] \{([^}]*)\}/)?.[1] ?? null;

  it("the registry and the stylesheet agree on the theme roster", async () => {
    const { CODE_THEMES } = await import("../lib/code-themes.js");
    expect(sets.map((s) => s.id).sort()).toEqual(
      CODE_THEMES.map((t) => t.id).sort(),
    );
  });

  it("every set defines the full token family on its own surface", () => {
    const TOKENS = ["bg", "base", "keyword", "type", "string", "attr", "symbol", "number", "comment", "title", "variable", "meta"];
    for (const { id, body } of sets) {
      for (const name of TOKENS) {
        expect(rawToken(body, name), `${id} --code-${name}`).not.toBeNull();
      }
    }
  });

  it("every set's base ink clears 4.5:1 on its own surface", () => {
    // Punctuation and unhighlighted text — the bulk of any file's pixels.
    for (const { id, body } of sets) {
      expect(ratio(hexToken(body, "base"), hexToken(body, "bg")), `${id} base on bg`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("fixed-hex text tokens clear 4.5:1 and comment/meta clear 3:1 on the theme surface", () => {
    for (const { id, body } of sets) {
      const surface = hexToken(body, "bg");
      for (const name of ["type", "string", "attr", "symbol", "number", "title"]) {
        expect(ratio(hexToken(body, name), surface), `${id} --code-${name} on ${surface}`).toBeGreaterThanOrEqual(4.5);
      }
      for (const name of ["comment", "meta"]) {
        expect(ratio(hexToken(body, name), surface), `${id} --code-${name} on ${surface}`).toBeGreaterThanOrEqual(3);
      }
      // The keyword slot may be accent-driven (var()) — the dedicated
      // oxagent test below measures it across the accent families.
      const keyword = hexToken(body, "keyword");
      if (keyword) {
        expect(ratio(keyword, surface), `${id} --code-keyword on ${surface}`).toBeGreaterThanOrEqual(4.5);
      } else {
        expect(id).toBe("oxagent");
      }
    }
  });

  it("the oxagent accent keyword clears AA on both appearance surfaces", () => {
    expect(oxagent, "oxagent set present").toBeTruthy();
    expect(rawToken(oxagent.body, "keyword")).toBe("var(--accent-bright)");
    // Dark appearance: the accent-bright values directly on the Monokai
    // surface.
    for (const ink of darkKeywordInks) {
      expect(ratio(ink, MONOKAI_SURFACE), `dark accent-bright #${ink} on #${MONOKAI_SURFACE}`).toBeGreaterThanOrEqual(4.5);
    }
    // Light appearance: the override retunes the family onto the chrome
    // surface and deliberately does NOT restate the keyword — the light
    // accent-bright twins are already darkened for light backgrounds, so
    // inheritance is the contract.
    expect(oxagentLightOverride, "light override present").toBeTruthy();
    expect(rawToken(oxagentLightOverride, "keyword")).toBeNull();
    expect(lightChromeSurface, "light chrome surface parsed").toBeTruthy();
    for (const ink of lightKeywordInks) {
      expect(ratio(ink, lightChromeSurface), `light accent-bright #${ink} on #${lightChromeSurface}`).toBeGreaterThanOrEqual(4.5);
    }
    // The override's own inks meet the same bars on the chrome surface.
    for (const name of ["base", "type", "string", "attr", "symbol", "number", "title"]) {
      const ink = hexToken(oxagentLightOverride, name);
      expect(ink, `oxagent light --code-${name}`).toBeTruthy();
      expect(ratio(ink, lightChromeSurface), `oxagent light --code-${name} on #${lightChromeSurface}`).toBeGreaterThanOrEqual(4.5);
    }
    for (const name of ["comment", "meta"]) {
      const ink = hexToken(oxagentLightOverride, name);
      expect(ink, `oxagent light --code-${name}`).toBeTruthy();
      expect(ratio(ink, lightChromeSurface), `oxagent light --code-${name} on #${lightChromeSurface}`).toBeGreaterThanOrEqual(3);
    }
  });

  it("keyword/string/number/title stay pairwise distinct within a set", () => {
    for (const { id, body } of sets) {
      const fixed = ["string", "number", "title"].map((name) => hexToken(body, name));
      expect(new Set(fixed).size, `${id} distinct fixed text tokens`).toBe(3);
      const keyword = hexToken(body, "keyword");
      if (keyword) {
        expect(fixed, `${id} keyword distinct from fixed trio`).not.toContain(keyword);
      } else {
        // Accent-driven keyword: no accent family may collapse into the
        // fixed trio in EITHER appearance — a collision would read as a
        // broken highlight.
        for (const ink of darkKeywordInks) {
          expect(fixed, `${id} dark accent ink #${ink} collides`).not.toContain(ink);
        }
        const lightFixed = ["string", "number", "title"].map((name) => hexToken(oxagentLightOverride, name));
        expect(new Set(lightFixed).size, `${id} distinct light text tokens`).toBe(3);
        for (const ink of lightKeywordInks) {
          expect(lightFixed, `${id} light accent ink #${ink} collides`).not.toContain(ink);
        }
      }
    }
  });
});

// The transcript's navigator is ONE control in ONE slot — the scroll column's
// bottom-right corner, the seat just above the composer and its send button —
// whose arrow turns toward whichever direction still has content (↓ back to the
// live edge while reading up, ↑ to the first row while the view rides the
// bottom). Each decision below is pinned because a one-line "fix" can undo it:
// the anchor (the scroller's own box), the fixed bottom-right slot, the single
// grid cell that makes two visible caps impossible, the small control-ladder
// size, the accent rim over a transparent centre, and resting translucency that
// clears on hover/focus. The visibility rules themselves are pinned in
// render/scroll-pin.test.js, where a real render exists.
describe("transcript navigator slot (↑/↓, bottom-right above the composer)", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const rule = (selector) => {
    const match = css.match(new RegExp(`${escape(selector)} \\{([^}]*)\\}`));
    expect(match, `${selector} must declare its own rule`).not.toBeNull();
    return match[1];
  };

  it("anchors the slot to the scroller's own box, bottom-right", () => {
    expect(rule(".transcript-scrollbox")).toMatch(/position:\s*relative/);
    const rail = rule(".transcript-rail");
    expect(rail).toMatch(/position:\s*absolute/);
    expect(rail).toMatch(/inset-block-end:/);
    expect(rail).toMatch(/inset-inline-end:\s*0/);
    // No top anchor and no end-to-end spread: the rail rides the seat just
    // above the composer, and the two-button rail spanning the column's ends is
    // the shape this replaces.
    expect(rail).not.toMatch(/inset-block-start:/);
    expect(rail).not.toMatch(/inset-block:/);
    expect(rail).not.toMatch(/space-between/);
  });

  it("keeps one slot: both caps claim the same grid cell", () => {
    expect(rule(".transcript-rail")).toMatch(/display:\s*grid/);
    // Sharing cell 1/1 is what makes a second visible cap impossible — a
    // flex row here would put ↑ and ↓ side by side again.
    expect(rule(".jump-latest")).toMatch(/grid-area:\s*1\s*\/\s*1/);
  });

  it("stays click-through around the caps so text under the rail is usable", () => {
    expect(rule(".transcript-rail")).toMatch(/pointer-events:\s*none/);
    expect(rule(".jump-latest")).toMatch(/pointer-events:\s*auto/);
  });

  it("sizes the caps from the control ladder with a half-size glyph", () => {
    const cap = rule(".jump-latest");
    expect(cap).toMatch(/width:\s*var\(--control-md\)/);
    expect(cap).toMatch(/height:\s*var\(--control-md\)/);
    expect(cap).toMatch(/border-radius:\s*50%/);
    expect(rule(".jump-latest .icon")).toMatch(/width:\s*14px/);
  });

  it("reads as part of the bar: accent rim, no fill", () => {
    const cap = rule(".jump-latest");
    expect(cap).toMatch(/border:\s*1px solid color-mix\(in srgb, var\(--accent-ink\)/);
    expect(cap).toMatch(/background:\s*transparent/);
  });

  it("rests translucent and comes to full strength on hover or keyboard focus", () => {
    const resting = rule(".jump-latest").match(/opacity:\s*(0?\.\d+)/);
    expect(resting, "the resting opacity must be a fraction, not full").not.toBeNull();
    expect(Number(resting[1])).toBeLessThan(0.75);
    expect(css).toMatch(/\.jump-latest:hover,\s*\.jump-latest:focus-visible \{[^}]*opacity:\s*1;/);
  });
});
