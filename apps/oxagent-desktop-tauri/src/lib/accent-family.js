// Accent-family generator (Settings → Appearance → Custom).
//
// An accent in this app is not a hue, it is a THEME: styles.css ships seven
// hand-tuned families that each re-anchor the status colors so no status hue
// can be mistaken for the accent, and theme.test.js pins those pairings. A free
// color picker has to hold the same contracts, so this module derives a whole
// family from the operator's pick instead of stamping one raw hex onto
// --accent.
//
// What it guarantees for any input color, per appearance (the same invariants
// theme.test.js measures on the static sheet — accent-family.test.js sweeps
// the hue circle and re-measures them here):
//   · --accent clears the UI-component bar on its background, and its bright
//     twin clears AA on the code surface (it becomes the code keyword).
//   · --bad / --warn / --good fills clear their backgrounds, their -ink twins
//     clear AA on their own 10% tints, and --bad-solid carries white ink at AA.
//   · every status color keeps its semantic hue and yields only when the accent
//     claims it — by shifting tone, never hue — so a red pick cannot put the
//     error on its own color and an amber pick cannot erase the caution.
//   · success additionally moves off its own hue when the accent is itself the
//     green, because a green success on a green accent reads as "selected".
//
// The values are consumed as inline custom properties set by applyAccent; the
// [data-accent="custom"] blocks in styles.css bind them to the shared token
// names and sit BEFORE the Increase Contrast override, so that preference keeps
// outranking the pairing exactly as it does for the hand-tuned families.
//
// Deliberately NOT here: deriving a status hue from the accent. HIG keeps
// meaning-bearing color exempt from accent override (a fixed-color sidebar icon
// is recolored by nothing), and this sheet's status layer is Apple's system
// colors — #ff4245 / #30d158 under dark, #ff6165 / #4ad968 / #ffa056 under
// Increase Contrast, all verbatim. An accent-derived caution would trade that
// for palette coherence.

import {
  parseHex,
  toHex,
  rgbToHsl,
  hslToRgb,
  relativeLuminance,
  contrastRatio,
  blendOver,
  hueDistance,
  lightnessForContrast,
  lightnessForLuminance,
  isHexColor,
  normalizeHex,
} from "./color.js";

// The surfaces a derived token is measured against — these mirror the base
// palette in styles.css (dark --bg, light --bg / --bg-elevated) so a value
// fitted here measures the same against the real chrome.
const DARK_BG = "#1f1f21";
const LIGHT_BG = "#ffffff";
const DARK_CODE_BG = "#272822"; // Monokai, the default code surface under dark
const LIGHT_CODE_BG = "#f7f8fa"; // --bg-elevated, the default code surface under light
const WHITE = "#ffffff";

// Status anchors — the semantic hues the hand-tuned families use, which are
// Apple's system colors under dark. Each keeps its hue for every accent and
// yields only when the accent claims it (see anchoredStatusColor).
const ERROR_HUE = 349; // rose — the pair every cool family uses
const ERROR_SAT = 0.85;
const ERROR_INK_SAT = 0.72;
const WARN_HUE = 36; // the house amber
const WARN_SAT = 0.95;
const SUCCESS_HUE = 135;
const SUCCESS_SAT = 0.62;
// When the accent IS the green, success moves to one of these — the first that
// is ≥20° clear of the accent, so a teal-green pick cannot read as "selected".
// Unlike the error and the caution, success cannot separate by tone alone: a
// deeper green on a green accent still reads as "selected", so it has to leave
// the hue. Teal keeps the positive read while escaping the collision.
const SUCCESS_ALT_HUES = [172, 190, 205];

// The oxagent code theme's fixed string/number/title inks. The accent-bright
// twin becomes the code keyword, so it must not land exactly on one of them or
// two tokens collapse to one color.
const DARK_CODE_INKS = ["#e6db74", "#ae81ff", "#a6e22e"];

const SOFT_ALPHA_DARK = 0.14;
const SOFT_ALPHA_LIGHT = 0.1;

// Fills clear the WCAG UI-component bar comfortably above it, approximating the
// house tones (the hand-tuned errors and cautions run ~5-8:1, not a bare 3:1).
const FILL_RATIO = 4.5;
const INK_RATIO = 4.5; // AA for small text
const MIN_LUM_GAP = 0.06;
const MIN_HUE_GAP = 20;

const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
const rgbOf = (hex) => parseHex(hex);
const lumOf = (hex) => relativeLuminance(rgbOf(hex));
const contrastOf = (a, b) => contrastRatio(rgbOf(a), rgbOf(b));
const colorAt = (h, s, l) => toHex(hslToRgb({ h, s, l: clamp(l, 0, 1) }));

function rgbaString(hex, alpha) {
  const { r, g, b } = rgbOf(hex);
  return `rgba(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)}, ${alpha})`;
}

/// `fg` at `alpha` over `bg`, as hex — the tint a contrast contract is
/// measured against.
function tintOver(fg, bg, alpha) {
  return toHex(blendOver(rgbOf(fg), alpha, rgbOf(bg)));
}

/// A color at `hue` that clears `ratio` against `bg` on the requested side.
function fillFor(hue, sat, bg, ratio, side) {
  return colorAt(hue, sat, lightnessForContrast(hue, sat, bg, ratio, side));
}

/// A status fill at its semantic `hue`, yielding only when the accent claims
/// that hue. Three statuses, one rule: keep the hue (it carries the meaning —
/// HIG keeps meaning-bearing color exempt from accent override), separate by
/// TONE when the accent would sit on it, and hold the fill bar throughout.
/// The error and the caution share this; success needs more (see
/// successHueFor), because a deeper green on a green accent still reads as
/// "selected" rather than "passed".
function anchoredStatusColor(hue, sat, bg, side, accentHue, accentHex) {
  const base = fillFor(hue, sat, bg, FILL_RATIO, side);
  if (hueDistance(hue, accentHue) >= MIN_HUE_GAP) return base;
  if (Math.abs(lumOf(base) - lumOf(accentHex)) >= MIN_LUM_GAP) return base;
  const accentLum = lumOf(accentHex);
  // Prefer the darker tone; fall back to lighter only when the deeper shade
  // cannot hold the fill bar on this background.
  for (const target of [accentLum - 0.08, accentLum + 0.08]) {
    if (target <= 0.02 || target >= 0.98) continue;
    const candidate = colorAt(hue, sat, lightnessForLuminance(hue, sat, target));
    if (contrastOf(candidate, bg) >= FILL_RATIO) return candidate;
  }
  return base;
}

/// Success's hue: the house green, moved off the accent when the accent is it.
function successHueFor(accentHue) {
  if (hueDistance(SUCCESS_HUE, accentHue) >= MIN_HUE_GAP) return SUCCESS_HUE;
  return SUCCESS_ALT_HUES.find((alt) => hueDistance(alt, accentHue) >= MIN_HUE_GAP) ?? SUCCESS_HUE;
}

/// The accent-bright twin, nudged off an exact collision with a fixed code ink
/// (it is the code keyword: two tokens sharing one color reads as a broken
/// highlight).
function avoidCodeInk(hex, h, s) {
  if (!DARK_CODE_INKS.includes(hex)) return hex;
  const { l } = rgbToHsl(rgbOf(hex));
  for (const step of [0.05, -0.05, 0.1, -0.1]) {
    const candidate = colorAt(h, s, l + step);
    if (!DARK_CODE_INKS.includes(candidate) && contrastOf(candidate, DARK_CODE_BG) >= INK_RATIO) {
      return candidate;
    }
  }
  return hex;
}

function darkAppearance(base) {
  const { h, s, l } = rgbToHsl(base);
  // The operator's hue and saturation are kept; lightness is clamped into the
  // band a dark surface can carry, and lifted if the pick is too dim to read
  // as a fill.
  let accent = colorAt(h, s, clamp(l, 0.44, 0.68));
  if (contrastOf(accent, DARK_BG) < FILL_RATIO) accent = fillFor(h, s, DARK_BG, FILL_RATIO, "above");

  const error = anchoredStatusColor(ERROR_HUE, ERROR_SAT, DARK_BG, "above", h, accent);
  const warn = anchoredStatusColor(WARN_HUE, WARN_SAT, DARK_BG, "above", h, accent);
  const successHue = successHueFor(h);
  const bright = avoidCodeInk(fillFor(h, s, DARK_CODE_BG, INK_RATIO, "above"), h, s);
  const success = fillFor(successHue, SUCCESS_SAT, DARK_BG, FILL_RATIO, "above");

  const vars = {
    "--accent-custom": accent,
    "--accent-custom-soft": rgbaString(accent, SOFT_ALPHA_DARK),
    "--accent-custom-bright": bright,
    "--accent-custom-ink": bright,
    "--bad-custom": error,
    "--bad-custom-ink": fillFor(ERROR_HUE, ERROR_INK_SAT, tintOver(error, DARK_BG, 0.1), INK_RATIO, "above"),
    "--bad-custom-solid": fillFor(ERROR_HUE, 0.8, WHITE, INK_RATIO, "below"),
    "--warn-custom": warn,
    "--warn-custom-ink": fillFor(WARN_HUE, WARN_SAT, tintOver(warn, DARK_BG, 0.1), INK_RATIO, "above"),
    "--good-custom": success,
    "--good-custom-ink": fillFor(successHue, SUCCESS_SAT, tintOver(success, DARK_BG, 0.1), INK_RATIO, "above"),
  };

  // A pick too light to carry white ink (yellow, mint, pale pink) needs the
  // primary fill darkened, exactly as the green and graphite families do.
  if (contrastOf(WHITE, accent) < FILL_RATIO) {
    const fill = fillFor(h, s, WHITE, FILL_RATIO, "below");
    vars["--accent-custom-fill"] = fill;
    vars["--accent-custom-hover"] = toHex(blendOver(rgbOf(fill), 0.14, rgbOf(WHITE)));
  }
  return vars;
}

function lightAppearance(base) {
  const { h, s } = rgbToHsl(base);
  // Light surfaces want a darker accent that carries white ink at the same bar.
  const accent = fillFor(h, s, LIGHT_BG, FILL_RATIO, "below");

  const error = anchoredStatusColor(ERROR_HUE, ERROR_SAT, LIGHT_BG, "below", h, accent);
  const warn = anchoredStatusColor(WARN_HUE, WARN_SAT, LIGHT_BG, "below", h, accent);
  const successHue = successHueFor(h);
  const success = fillFor(successHue, SUCCESS_SAT, LIGHT_BG, FILL_RATIO, "below");

  return {
    "--accent-custom-light": accent,
    "--accent-custom-light-soft": rgbaString(accent, SOFT_ALPHA_LIGHT),
    "--accent-custom-light-bright": fillFor(h, s, LIGHT_CODE_BG, INK_RATIO, "below"),
    "--accent-custom-light-ink": fillFor(h, s, tintOver(accent, LIGHT_BG, SOFT_ALPHA_LIGHT), INK_RATIO, "below"),
    "--bad-custom-light": error,
    "--bad-custom-light-ink": fillFor(ERROR_HUE, ERROR_INK_SAT, tintOver(error, LIGHT_BG, 0.1), INK_RATIO, "below"),
    "--warn-custom-light": warn,
    "--warn-custom-light-ink": fillFor(WARN_HUE, WARN_SAT, tintOver(warn, LIGHT_BG, 0.1), INK_RATIO, "below"),
    "--good-custom-light": success,
    "--good-custom-light-ink": fillFor(successHue, SUCCESS_SAT, tintOver(success, LIGHT_BG, 0.1), INK_RATIO, "below"),
  };
}

/// Every property name the generator may set, so the applier can clear them
/// when the operator returns to a preset family.
export const CUSTOM_ACCENT_VAR_NAMES = Object.freeze([
  "--accent-custom",
  "--accent-custom-soft",
  "--accent-custom-bright",
  "--accent-custom-ink",
  "--accent-custom-fill",
  "--accent-custom-hover",
  "--bad-custom",
  "--bad-custom-ink",
  "--bad-custom-solid",
  "--warn-custom",
  "--warn-custom-ink",
  "--good-custom",
  "--good-custom-ink",
  "--accent-custom-light",
  "--accent-custom-light-soft",
  "--accent-custom-light-bright",
  "--accent-custom-light-ink",
  "--accent-custom-light-fill",
  "--accent-custom-light-hover",
  "--bad-custom-light",
  "--bad-custom-light-ink",
  "--warn-custom-light",
  "--warn-custom-light-ink",
  "--good-custom-light",
  "--good-custom-light-ink",
]);

/// The full token map for a picked color, or null when it is not a hex color.
export function deriveAccentFamily(hex) {
  const base = parseHex(hex);
  if (!base) return null;
  return { dark: darkAppearance(base), light: lightAppearance(base) };
}

/// The flat `--…: value` map applyAccent writes as inline properties.
export function customAccentVars(hex) {
  const family = deriveAccentFamily(hex);
  if (!family) return {};
  return { ...family.dark, ...family.light };
}

export const DEFAULT_CUSTOM_ACCENT = "#d4762a";

export { isHexColor, normalizeHex };
