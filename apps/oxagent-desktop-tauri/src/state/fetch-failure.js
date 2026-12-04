// One classifier for the question every error surface has to answer: is the
// thing I asked for GONE, or just not reachable right now?
//
// The two answers need opposite affordances. A transient failure keeps its
// Retry — re-asking can succeed. A gone artifact must NOT: re-asking returns
// the same absence, so a Retry there is a button that fails identically
// forever, and the operator learns to distrust every Retry on the surface.
//
// This started as a panel-local rule (`isMissingPathError` in
// state/project-diff.js, for a file the agent created and later removed) and is
// now the shared answer, so each surface classifies instead of guessing:
//   - gone      → say what is missing, point at what to do instead
//   - transient → Retry
//
// It matches the WORDING, not the status, because `api.js`'s `gateway()` throws
// a JSON error body's `error` field bare — `Receipt 'x' not found`, with no
// `Request failed (HTTP 404)` prefix to match on. (That shape is the whole
// reason this reads the way it does: a status-only classifier would have passed
// every unit test here and been a silent no-op against the real gateway. The
// `receipt-gone-no-retry` drill is what caught it.)

/// The resource is absent and re-fetching cannot change that: a workspace path
/// the gateway cannot resolve, a flight receipt it holds no row for. Immutable
/// or deleted-by-definition artifacts live here; anything a retry could still
/// satisfy (timeouts, 5xx, a gateway restarting, an unknown route) does not.
export function isGoneError(message) {
  const text = String(message || "").trim();
  if (!text) return false;
  if (/^Path not found\b/.test(text)) return true;
  return /\bnot found\b/i.test(text);
}