// Named code-syntax themes (Settings → Basic). The CSS side lives in
// styles.css as [data-code-theme] sets over the --code-* family — this
// module is the registry the picker, the applier, and the tests read so the
// IDs never drift between JS and CSS. Every theme holds its own palette AND
// surface in both UI appearances; the OxAgent default additionally follows
// dark/light (Monokai under dark, a hue-faithful light twin under light)
// and its primary (keyword) ink follows the accent picker — its swatch
// triple carries var(--accent-bright) so the chip previews the live accent.
//
// `swatch` is the [keyword, string, comment] triple the settings chips
// preview. Values mirror the styles.css blocks — change them together.

export const CODE_THEMES = [
  { id: "oxagent", label: "OxAgent", swatch: ["var(--accent-bright)", "#e6db74", "#75715e"] },
  { id: "github-dark", label: "GitHub Dark", swatch: ["#ff7b72", "#a5d6ff", "#8b949e"] },
  { id: "github-light", label: "GitHub Light", swatch: ["#cf222e", "#0a3069", "#57606a"] },
  { id: "one-dark", label: "One Dark", swatch: ["#c678dd", "#98c379", "#737c8b"] },
  { id: "dracula", label: "Dracula", swatch: ["#ff79c6", "#f1fa8c", "#7285b7"] },
  { id: "nord", label: "Nord", swatch: ["#81a1c1", "#a3be8c", "#7b88a1"] },
  { id: "solarized-light", label: "Solarized Light", swatch: ["#5f7200", "#1a7a72", "#7c9295"] },
];

export const CODE_THEME_IDS = new Set(CODE_THEMES.map((theme) => theme.id));

export const DEFAULT_CODE_THEME = "oxagent";

/// Display label for an id, tolerating an unknown/missing value ("OxAgent" —
/// the applier validates before stamping, so this only serves stale state
/// reads; a legacy stored "ox" resolves through the same fallback).
export function codeThemeLabel(id) {
  return CODE_THEMES.find((theme) => theme.id === id)?.label || "OxAgent";
}

/// The chip-preview triple for an id (the keyword entry may be a var()
/// reference — chips render it as an inline style, which resolves live).
export function codeThemeSwatch(id) {
  return CODE_THEMES.find((theme) => theme.id === id)?.swatch ?? null;
}
