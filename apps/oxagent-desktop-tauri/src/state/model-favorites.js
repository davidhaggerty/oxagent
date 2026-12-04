// Favorited model rows (render/composer.js's model picker).
//
// The picker lists every configured profile and detected model across every
// connection; on a multi-provider setup the model an operator actually uses
// sits several collapsible sections down. Starring a row pins a copy of it
// into a Favorites section at the top of the popover — the browser-bookmark
// shape: the favorites list stores row ids (the same `data-agent` value the
// pick action reads: a profile id, or `<connection>::<model>` for a detected
// pin), and the section is a VIEW over what currently exists. A favorited
// row whose profile or connection disappears silently leaves the section
// (its stored id stays, bounded, so re-adding the profile restores the pin)
// rather than rendering a dead row that would fail to pin.

const KEY = "oxagent.modelFavorites";
const MAX = 100;

/// Favorited row ids, newest first. Tolerates an unreadable/foreign value
/// (hand-edited storage, a payload from an older shape) by reading as empty
/// rather than throwing into the render path.
export function modelFavoriteIds() {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(raw) ? raw.filter((id) => typeof id === "string" && id) : [];
  } catch {
    return [];
  }
}

export function isModelFavorite(id) {
  const key = String(id || "");
  return key !== "" && modelFavoriteIds().includes(key);
}

/// Toggle one row's favorite mark. Idempotent: re-favoriting moves the id to
/// the front (favorites order == section order) instead of duplicating it.
export function toggleModelFavorite(id) {
  const key = String(id || "");
  if (!key) return;
  const next = isModelFavorite(key)
    ? modelFavoriteIds().filter((existing) => existing !== key)
    : [key, ...modelFavoriteIds()].slice(0, MAX);
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    // Storage unavailable (quota, private mode): the toggle is lost for this
    // session — the render still reflects nothing, no partial state.
  }
}
