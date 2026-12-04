// Operator surface for the session's "always allow" command-prefix grants
// (card 55): the approval floater's Always-Allow button mints session-scoped
// grants in gateway memory, and until this modal the only way to see them
// was nothing — they were invisible. The modal lists every prefix (one
// code line each) and offers Clear all (DELETE .../approved-prefixes).

import { esc } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

/// Render the approved-prefixes modal from the already-fetched read:
/// `{ prefixes: string[], sessionId }`. The subtitle states the lifetime
/// honestly (in-memory, cleared on session delete).
export function approvedPrefixesModal(prefixes, { sessionId = "" } = {}) {
  const list = prefixes || [];
  const rows = list.map((prefix) => `<div class="approval-prefix-row"><code>${esc(String(prefix))}</code></div>`);
  const count = list.length;
  showModal(`
    ${modalHead({
      title: "Always-Allowed Commands",
      subtitle: count
        ? `${count} prefix${count === 1 ? "" : "es"} granted for this session — live until cleared or the session is deleted.`
        : "No always-allow grants for this session yet.",
    })}
    <div class="approval-prefixes-list">
      ${rows.join("") || `<p class="empty">No grants — “Always allow” on a shell approval mints one here.</p>`}
    </div>
    ${count ? `<button type="button" class="link danger" data-action="clear-approved-prefixes" data-session-id="${esc(sessionId)}">Clear all grants</button>` : ""}
  `);
}
