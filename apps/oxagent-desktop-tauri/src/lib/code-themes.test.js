// Registry integrity for the code-theme picker (lib/code-themes.js). The
// settings chips, the applier's validation, and the styles.css
// [data-code-theme] blocks must agree on ids; the swatch triples feed
// rendered style attributes, so they must be well-formed hex.

import { describe, it, expect } from "vitest";
import { CODE_THEMES, CODE_THEME_IDS, DEFAULT_CODE_THEME, codeThemeLabel, codeThemeSwatch } from "./code-themes.js";

// A swatch entry is a CSS color: fixed hex, or a var() reference (the
// OxAgent chip's keyword dot rides the live accent).
const COLOR = /^(#[0-9a-f]{6}|var\(--[a-z0-9-]+\))$/;

describe("code theme registry", () => {
  it("starts with the oxagent default and unique ids", () => {
    expect(CODE_THEMES[0].id).toBe("oxagent");
    expect(new Set(CODE_THEMES.map((t) => t.id)).size).toBe(CODE_THEMES.length);
    expect([...CODE_THEME_IDS]).toContain("oxagent");
  });

  it("carries a display label for every id", () => {
    for (const theme of CODE_THEMES) {
      expect(codeThemeLabel(theme.id)).toBe(theme.label);
      expect(theme.label.length).toBeGreaterThan(0);
    }
  });

  it("previews every theme with a keyword/string/comment triple", () => {
    for (const theme of CODE_THEMES) {
      const swatch = codeThemeSwatch(theme.id);
      expect(swatch, `${theme.id} swatch`).toHaveLength(3);
      for (const c of swatch) expect(c, `${theme.id} swatch entry`).toMatch(COLOR);
    }
    // The OxAgent chip's keyword dot must stay accent-driven, never a
    // frozen hex — the preview tracks the accent picker.
    expect(codeThemeSwatch("oxagent")[0]).toMatch(/^var\(--accent/);
  });

  it("fails soft to the oxagent default for unknown ids", () => {
    expect(codeThemeLabel("nope")).toBe("OxAgent");
    expect(codeThemeSwatch("nope")).toBeNull();
    expect(DEFAULT_CODE_THEME).toBe("oxagent");
  });
});
