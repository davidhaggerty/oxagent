// The gateway's bridge marker on a truncated tool result (transcript-ui
//). The grammar is a wire contract written by
// `crates/agent/src/runner/support.rs::truncate_tool_output`:
//   {head}\n... (output truncated: S of T chars shown, K omitted[; full
//   output saved to: <workspace-relative spool path>][; re-read with
//   start_line/end_line to page the omitted middle]) ...\n{tail}
// The desktop parses it to lift the counts out of the output wall and to
// offer the spool as a one-click load.

const MARKER_LINE_RE =
  /\.\.\. \(output truncated: (\d+) of (\d+) chars shown, (\d+) omitted(?:; full output saved to: ([^\n;)]+))?(?:; re-read with start_line\/end_line to page the omitted middle)?\) \.\.\./;

/// Parse the marker out of a tool result's text. Returns null for ordinary
/// output. `spoolPath` is null when nothing was spooled (e.g. a re-truncated
/// spool read) — the notice then stays counts-only.
export function parseTruncationMarker(text) {
  const match = String(text || "").match(MARKER_LINE_RE);
  if (!match) return null;
  return {
    shown: Number(match[1]),
    total: Number(match[2]),
    omitted: Number(match[3]),
    spoolPath: match[4]?.trim() || null,
  };
}

/// The ACTIVITY layer's simpler shape (live rows): the evidence preview
/// (`shared/src/activity.rs:69`) truncates head+tail with counts only — no
/// total, no spool. Distinct grammar so the two layers can't be confused.
const ACTIVITY_MARKER_RE = /\.\.\. \(output truncated: (\d+) chars omitted\) \.\.\./;

/// Parse the activity preview's counts-only marker. The spool-marker grammar
/// (which also names "chars shown") must NOT match here — it means a
/// different layer with a different remedy.
export function parseActivityTruncationMarker(text) {
  const match = String(text || "").match(ACTIVITY_MARKER_RE);
  if (!match) return null;
  return { omitted: Number(match[1]) };
}

/// Drop the activity marker line, joining head and tail across the seam.
export function stripActivityTruncationMarker(text) {
  return String(text || "").replace(/\n?\.\.\. \(output truncated: \d+ chars omitted\) \.\.\.\n?/, "\n");
}

/// Drop the marker line, joining head and tail across the seam. The marker
/// sits between the head and tail slices, so the seam replacement is the
/// newline that separated head from tail.
export function stripTruncationMarker(text) {
  return String(text || "").replace(
    /\n?\.\.\. \(output truncated: \d+ of \d+ chars shown, \d+ omitted(?:; full output saved to: [^\n)]+)?(?:; re-read with start_line\/end_line to page the omitted middle)?\) \.\.\.\n?/,
    "\n",
  );
}
