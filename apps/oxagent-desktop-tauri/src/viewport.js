// The phone-sheet threshold, in its own import-free module so both the
// gesture layer (which imports state) and state/api modules (which the
// gesture layer transitively imports) can read ONE number without an import
// cycle. float-gesture.js re-exports it — existing callers and tests keep
// their import path.
export const SHEET_VIEWPORT_MAX = 640;

/// A phone-width viewport (≤ SHEET_VIEWPORT_MAX): float windows are sheets
/// fitted to the viewport and the gestures are refused (see float-gesture.js).
export function isSheetViewport() {
  return typeof window !== "undefined" && window.innerWidth <= SHEET_VIEWPORT_MAX;
}
