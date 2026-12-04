// Pure sRGB color math for the accent-family generator (accent-family.js).
// Everything here is DOM-free and state-free so the generator and its tests
// share one implementation. Colors are plain `{ r, g, b }` objects (0-255);
// HSL carries hue in degrees and saturation/lightness as floats in [0, 1].
// The luminance formula and its 0.03928 threshold deliberately match the
// contrast harness in theme.test.js so a value fitted here measures the same
// there.

const HEX_RE = /^#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;

export function isHexColor(value) {
  return typeof value === "string" && HEX_RE.test(value.trim());
}

/// Canonical `#rrggbb`, or null when the input is not a hex color.
export function normalizeHex(value) {
  if (!isHexColor(value)) return null;
  const raw = value.trim().replace(/^#/, "");
  const full = raw.length === 3 ? raw.split("").map((c) => c + c).join("") : raw;
  return `#${full.toLowerCase()}`;
}

export function parseHex(value) {
  const hex = normalizeHex(value);
  if (!hex) return null;
  return {
    r: parseInt(hex.slice(1, 3), 16),
    g: parseInt(hex.slice(3, 5), 16),
    b: parseInt(hex.slice(5, 7), 16),
  };
}

export function toHex({ r, g, b }) {
  const byte = (v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, "0");
  return `#${byte(r)}${byte(g)}${byte(b)}`;
}

export function rgbToHsl({ r, g, b }) {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return { h: 0, s: 0, l };
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h;
  if (max === rn) h = ((gn - bn) / d + (gn < bn ? 6 : 0)) * 60;
  else if (max === gn) h = ((bn - rn) / d + 2) * 60;
  else h = ((rn - gn) / d + 4) * 60;
  return { h, s, l };
}

export function hslToRgb({ h, s, l }) {
  const hue = (((h % 360) + 360) % 360) / 360;
  if (s === 0) {
    const v = l * 255;
    return { r: v, g: v, b: v };
  }
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const channel = (t) => {
    let tt = t;
    if (tt < 0) tt += 1;
    if (tt > 1) tt -= 1;
    if (tt < 1 / 6) return p + (q - p) * 6 * tt;
    if (tt < 1 / 2) return q;
    if (tt < 2 / 3) return p + (q - p) * (2 / 3 - tt) * 6;
    return p;
  };
  return { r: channel(hue + 1 / 3) * 255, g: channel(hue) * 255, b: channel(hue - 1 / 3) * 255 };
}

export function relativeLuminance({ r, g, b }) {
  const lin = (v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

export function contrastRatio(a, b) {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/// `fg` painted at `alpha` over an opaque `bg` — the tint surfaces the
/// contrast contracts are measured against.
export function blendOver(fg, alpha, bg) {
  return {
    r: fg.r * alpha + bg.r * (1 - alpha),
    g: fg.g * alpha + bg.g * (1 - alpha),
    b: fg.b * alpha + bg.b * (1 - alpha),
  };
}

export function mix(a, b, t) {
  return { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t };
}

/// Shortest distance between two hue angles in degrees.
export function hueDistance(a, b) {
  const d = Math.abs(a - b) % 360;
  return Math.min(d, 360 - d);
}

/// Lightness whose color reaches `target` relative luminance. Luminance rises
/// monotonically with lightness at a fixed hue/saturation, so a bisection is
/// exact.
export function lightnessForLuminance(h, s, target) {
  const t = Math.max(0, Math.min(1, target));
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 30; i++) {
    const mid = (lo + hi) / 2;
    if (relativeLuminance(hslToRgb({ h, s, l: mid })) < t) lo = mid;
    else hi = mid;
  }
  return (lo + hi) / 2;
}

/// Lightness whose color holds at least `ratio` against `bg`, on the requested
/// side ("above" = lighter than the background, "below" = darker). The target
/// is overshot slightly so rounding to 8-bit sRGB never lands a hair under the
/// bar the value was fitted to.
export function lightnessForContrast(h, s, bg, ratio, side = "above") {
  const bgRgb = typeof bg === "string" ? parseHex(bg) : bg;
  const bgLum = relativeLuminance(bgRgb);
  const wanted = ratio * 1.04;
  const target = side === "above"
    ? wanted * (bgLum + 0.05) - 0.05
    : (bgLum + 0.05) / wanted - 0.05;
  return lightnessForLuminance(h, s, target);
}
