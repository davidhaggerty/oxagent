// The derived accent family's contract: a color the operator picks with a
// free picker has to hold the SAME invariants the seven hand-tuned families in
// styles.css are pinned to (theme.test.js measures those from the static
// sheet). Those tests cannot see a generated family, so this sweep re-measures
// the invariants here across the whole hue circle — if the generator can hand
// back a family that breaks one, the picker is shipping a theme that lies.

import { describe, it, expect } from "vitest";
import {
  parseHex,
  toHex,
  hslToRgb,
  relativeLuminance,
  contrastRatio,
  blendOver,
  hueDistance,
  isHexColor,
  normalizeHex,
} from "./color.js";
import { customAccentVars, deriveAccentFamily, CUSTOM_ACCENT_VAR_NAMES } from "./accent-family.js";

const DARK_BG = "#1f1f21";
const LIGHT_BG = "#ffffff";
const DARK_CODE_BG = "#272822";
const LIGHT_CODE_BG = "#f7f8fa";

const lum = (hex) => relativeLuminance(parseHex(hex));
const ratio = (a, b) => contrastRatio(parseHex(a), parseHex(b));
const hue = (hex) => {
  const { r, g, b } = parseHex(hex);
  const rn = r / 255, gn = g / 255, bn = b / 255;
  const max = Math.max(rn, gn, bn), min = Math.min(rn, gn, bn), d = max - min;
  if (d === 0) return 0;
  const off = max === rn ? ((gn - bn) / d) % 6 : max === gn ? (bn - rn) / d + 2 : (rn - gn) / d + 4;
  return (off * 60 + 360) % 360;
};
const gap = (a, b) => hueDistance(hue(a), hue(b));
const tint = (fg, alpha, bg) => toHex(blendOver(parseHex(fg), alpha, parseHex(bg)));

// A representative slice of the picker: every hue at two saturations and three
// lightnesses — gray, vivid, near-white, near-black, and the muddy middle.
const SAMPLES = [];
for (let h = 0; h < 360; h += 5) {
  for (const s of [1, 0.55]) {
    for (const l of [0.2, 0.5, 0.85]) {
      SAMPLES.push(toHex(hslToRgb({ h, s, l })));
    }
  }
}

describe("deriveAccentFamily — input handling", () => {
  it("accepts hex in any form, rejects the rest", () => {
    expect(isHexColor("#abc")).toBe(true);
    expect(isHexColor("d4762a")).toBe(true);
    expect(isHexColor("#d4762a")).toBe(true);
    expect(isHexColor("rebeccapurple")).toBe(false);
    expect(isHexColor("")).toBe(false);
    expect(normalizeHex("#ABC")).toBe("#aabbcc");
    expect(normalizeHex("not-a-color")).toBeNull();
    expect(deriveAccentFamily("nope")).toBeNull();
    expect(customAccentVars("nope")).toEqual({});
  });

  it("emits exactly the token map applyAccent can clear", () => {
    const vars = customAccentVars("#3b82f6");
    for (const name of Object.keys(vars)) {
      expect(CUSTOM_ACCENT_VAR_NAMES, `${name} must be clearable`).toContain(name);
    }
    // The core family is always present; the primary-fill override is
    // conditional (only for accents too light to carry white ink).
    for (const name of ["--accent-custom", "--bad-custom", "--warn-custom", "--good-custom",
      "--accent-custom-light", "--bad-custom-light", "--warn-custom-light", "--good-custom-light"]) {
      expect(vars[name], `${name} present`).toBeTruthy();
    }
  });
});

describe("deriveAccentFamily — contrast contracts (hue sweep)", () => {
  it("the accent clears its background and carries white ink at the UI bar", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      // Dark: the accent is a fill; if it cannot carry white text, the family
      // supplies a darker primary fill (as the green/graphite families do).
      expect(ratio(vars["--accent-custom"], DARK_BG), `${hex} dark accent on bg`).toBeGreaterThanOrEqual(3);
      const darkFill = vars["--accent-custom-fill"] || vars["--accent-custom"];
      expect(ratio("#ffffff", darkFill), `${hex} white on dark primary fill`).toBeGreaterThanOrEqual(3);
      // Light: the accent is always dark enough to carry white ink.
      expect(ratio("#ffffff", vars["--accent-custom-light"]), `${hex} white on light accent`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("the accent's bright twin clears AA on the code surface (it is the keyword)", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      expect(ratio(vars["--accent-custom-bright"], DARK_CODE_BG), `${hex} dark keyword on Monokai`).toBeGreaterThanOrEqual(4.5);
      expect(ratio(vars["--accent-custom-light-bright"], LIGHT_CODE_BG), `${hex} light keyword on chrome`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("the light accent ink clears AA on its own soft tint", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      const soft = vars["--accent-custom-light-soft"];
      const alpha = Number(soft.match(/,\s*([0-9.]+)\)$/)[1]);
      const rgb = `#${soft.match(/(\d+),\s*(\d+),\s*(\d+)/).slice(1)
        .map((v) => Number(v).toString(16).padStart(2, "0")).join("")}`;
      const railTint = tint(rgb, alpha, LIGHT_BG);
      expect(ratio(vars["--accent-custom-light-ink"], railTint), `${hex} accent ink on soft tint`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("every status fill clears its page, every ink clears its own 10% tint", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      const pairs = [
        ["--bad-custom", "--bad-custom-ink", DARK_BG, "dark error"],
        ["--warn-custom", "--warn-custom-ink", DARK_BG, "dark warn"],
        ["--good-custom", "--good-custom-ink", DARK_BG, "dark success"],
        ["--bad-custom-light", "--bad-custom-light-ink", LIGHT_BG, "light error"],
        ["--warn-custom-light", "--warn-custom-light-ink", LIGHT_BG, "light warn"],
        ["--good-custom-light", "--good-custom-light-ink", LIGHT_BG, "light success"],
      ];
      for (const [fillName, inkName, bg, label] of pairs) {
        const fill = vars[fillName];
        const ink = vars[inkName];
        expect(ratio(fill, bg), `${hex} ${label} fill on bg`).toBeGreaterThanOrEqual(3);
        expect(ratio(ink, tint(fill, 0.1, bg)), `${hex} ${label} ink on 10% tint`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("the solid error carries white ink at AA", () => {
    for (const hex of SAMPLES) {
      const solid = customAccentVars(hex)["--bad-custom-solid"];
      expect(ratio("#ffffff", solid), `${hex} white on --bad-solid`).toBeGreaterThanOrEqual(4.5);
    }
  });
});

describe("deriveAccentFamily — status separation (hue sweep)", () => {
  it("no error reads as its own accent (≥20° hue or ≥0.06 luminance)", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      for (const [accentName, badName, label] of [
        ["--accent-custom", "--bad-custom", "dark"],
        ["--accent-custom-light", "--bad-custom-light", "light"],
      ]) {
        const accent = vars[accentName];
        const bad = vars[badName];
        const byHue = gap(bad, accent) >= 20;
        const byTone = Math.abs(lum(bad) - lum(accent)) >= 0.06;
        expect(byHue || byTone, `${hex} ${label}: error #${bad} vs accent #${accent} — ${gap(bad, accent).toFixed(0)}°, Δlum ${Math.abs(lum(bad) - lum(accent)).toFixed(3)}`).toBe(true);
      }
    }
  });

  it("no warn reads as the error it sits beside", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      for (const [warnName, badName, label] of [
        ["--warn-custom", "--bad-custom", "dark"],
        ["--warn-custom-light", "--bad-custom-light", "light"],
      ]) {
        const byHue = gap(vars[warnName], vars[badName]) >= 20;
        const byTone = Math.abs(lum(vars[warnName]) - lum(vars[badName])) >= 0.06;
        expect(byHue || byTone, `${hex} ${label}: warn vs error`).toBe(true);
      }
    }
  });

  it("no warn reads as its own accent either (the amber collision)", () => {
    // The caution is the one status color anchored to a hue an operator can
    // plausibly pick — amber. Without the yield, an amber accent and the
    // caution would be the same color, which is the "same color, two meanings"
    // case HIG names. Same contract the error carries; same tone-only answer.
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      for (const [accentName, warnName, label] of [
        ["--accent-custom", "--warn-custom", "dark"],
        ["--accent-custom-light", "--warn-custom-light", "light"],
      ]) {
        const accent = vars[accentName];
        const warn = vars[warnName];
        const byHue = gap(warn, accent) >= 20;
        const byTone = Math.abs(lum(warn) - lum(accent)) >= 0.06;
        expect(byHue || byTone, `${hex} ${label}: warn #${warn} vs accent #${accent} — ${gap(warn, accent).toFixed(0)}°, Δlum ${Math.abs(lum(warn) - lum(accent)).toFixed(3)}`).toBe(true);
      }
    }
  });

  it("a green accent moves success off its own hue", () => {
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      for (const [accentName, goodNames, label] of [
        ["--accent-custom", ["--good-custom", "--good-custom-ink"], "dark"],
        ["--accent-custom-light", ["--good-custom-light", "--good-custom-light-ink"], "light"],
      ]) {
        const accent = vars[accentName];
        if (gap(accent, "#30d158") >= 20) continue; // accent is not the green
        for (const goodName of goodNames) {
          expect(gap(vars[goodName], accent), `${hex} ${label}: ${goodName} #${vars[goodName]} vs accent #${accent}`)
            .toBeGreaterThanOrEqual(20);
        }
      }
    }
  });

  it("the code keyword never collapses onto a fixed code ink", () => {
    const darkFixed = ["#e6db74", "#ae81ff", "#a6e22e"];
    const lightFixed = ["#9a6500", "#6d28d9", "#4d7c0f"]; // the light override's string/number/title
    for (const hex of SAMPLES) {
      const vars = customAccentVars(hex);
      expect(darkFixed, `${hex} dark keyword collides`).not.toContain(vars["--accent-custom-bright"]);
      expect(lightFixed, `${hex} light keyword collides`).not.toContain(vars["--accent-custom-light-bright"]);
    }
  });

  it("holds even when the pick is exactly a status hue", () => {
    // The awkward picks on purpose: the error red, the caution amber, the
    // success green, and a dead gray (no hue to separate with).
    for (const hex of ["#ff4245", "#ff9f0a", "#30d158", "#98989d", "#000000", "#ffffff"]) {
      const vars = customAccentVars(hex);
      expect(vars["--bad-custom"], `${hex}`).toBeTruthy();
      const darkByHue = gap(vars["--bad-custom"], vars["--accent-custom"]) >= 20;
      const darkByTone = Math.abs(lum(vars["--bad-custom"]) - lum(vars["--accent-custom"])) >= 0.06;
      expect(darkByHue || darkByTone, `${hex}: dark error vs accent`).toBe(true);
      // The caution yields too, when the pick is amber.
      const warnByHue = gap(vars["--warn-custom"], vars["--accent-custom"]) >= 20;
      const warnByTone = Math.abs(lum(vars["--warn-custom"]) - lum(vars["--accent-custom"])) >= 0.06;
      expect(warnByHue || warnByTone, `${hex}: dark warn vs accent`).toBe(true);
    }
  });

  it("a warm pick keeps the house amber caution", () => {
    // Amber IS the warm families' own brand caution, so it must not be rotated
    // away from an orange, red, or pink pick.
    for (const hex of ["#d4762a", "#ff4245", "#ff375f"]) {
      const vars = customAccentVars(hex);
      expect(gap(vars["--warn-custom"], "#ff9f0a"), `${hex} dark warn drifted off amber`).toBeLessThan(20);
      expect(gap(vars["--warn-custom-light"], "#b76b00"), `${hex} light warn drifted off amber`).toBeLessThan(20);
    }
  });
});
