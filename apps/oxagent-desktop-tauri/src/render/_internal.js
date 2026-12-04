// Shared rendering primitives (modals, toasts, focus snapshot, shimmer, error
// banner, overflow menu) used across the render/ feature modules. Feature
// modules import state.js, api.js, and this — never each other — so there are
// no feature→feature edges and thus no circular imports.

import { state, esc, modal, modalContent, getSwarmLaunchArmed, isBenchmarkRunHidden, definitionHasRuns } from "../state.js";
import { isGatewayDownDismissed } from "../state/gateway-health.js";
import { swarmForSession } from "../state/swarm.js";
import { routerForSession } from "../state/router.js";
// The OxAgent brand mark: authored pixel-art SVGs (lib/mark.js), never the
// tiled app-icon PNGs. The dark theme carries the warm brown colorway; the
// light theme carries the ink colorway (its near-black body needs a light
// surface to read).
import { brandMark } from "../lib/mark.js";
// Vendored morphdom (zero deps, single file in src/lib). See src/lib/morphdom.js.
import morphdom from "../lib/morphdom.js";
import { icon } from "../lib/icons.js";

/** The brand-mark SVG for the active color theme. */
export function themeMark() {
  return brandMark(state.theme === "light" ? "dark" : "brown");
}

/// Reachability as a light: a colored dot whose state lives in `aria-label`
/// (screen readers) and `title` (hover) instead of a "Ready"/"Offline" word.
/// The word was the loudest thing in a provider row — it sat inline with the
/// model name with no gap. Shared by the Providers modal's rows and the
/// benchmark wizard's model grid so the two surfaces can't drift on what
/// "ready" looks like (both compose the same `providerHealthy`).
export function statusLight(healthy) {
  const label = healthy ? "Ready" : "Offline";
  return `<span class="status-light ${healthy ? "good" : "bad"}" role="img" aria-label="${label}" title="${label}"></span>`;
}

/// A profile's role as a mark, not a phrase: one brain glyph, sized (and
/// tinted) by the role — the planner reads as the big one, a delegated worker
/// as the small quiet one. "Big Brain"/"Small Brain" stay as the accessible
/// name and the hover title, so the words are available without spending a
/// row's worth of width on them. `role` is the provider payload's `"big"` /
/// `"small"`; anything else reads as big, the default role.
export function brainMark(role) {
  const big = role !== "small";
  const label = big ? "Big Brain" : "Small Brain";
  return `<span class="brain-mark ${big ? "is-big" : "is-small"}" role="img" aria-label="${label}" title="${label}">${icon("brain")}</span>`;
}

/// The same mark as a control: clicking it switches the profile between the
/// two brain roles (a persisted profile write — `PATCH …/providers/:id/role`).
/// The role is a usage-time choice, so the toggle lives where models are picked
/// and listed instead of in the profile form; the label states the current role
/// and the click says what it does.
export function brainToggle(profile) {
  const id = profile?.agent_id || profile?.id || "";
  const big = profile?.role !== "small";
  const label = big ? "Big Brain" : "Small Brain";
  const next = big ? "Small Brain" : "Big Brain";
  return `<button type="button" class="brain-mark brain-toggle ${big ? "is-big" : "is-small"}" data-action="toggle-agent-role" data-agent="${esc(id)}" data-role="${big ? "small" : "big"}" aria-label="${label} — switch to ${next}" title="${label} — click to make this a ${next}">${icon("brain")}</button>`;
}

// Cap for a single operation's rendered content inside an approval surface.
// Patches can be large; the approver needs the shape + head of the change,
// not a page-long dump per file.
const APPROVAL_ARG_CONTENT_CAP = 16 * 1024;

/// Render the raw tool-call arguments of a file-write approval (workspace_patch
/// carries the full patch — mode, path, and content per operation). The one-line
/// `preview` ("create src/lib.rs") tells the operator WHAT changes; this shows
/// the actual content they're approving. Anything unexpected (missing payload,
/// unparseable JSON) degrades to nothing — the one-line preview + Approve/Deny
/// surface stays intact. Shared by the chat floater, the swarm-child approval
/// card, and the inspector approval so the three surfaces can never drift.
export function approvalArgumentsDetails(a) {
  if (!a?.argumentsJson) return "";
  let args;
  try {
    args = JSON.parse(a.argumentsJson);
  } catch {
    return "";
  }
  const operations = Array.isArray(args?.operations) ? args.operations : [];
  if (operations.length === 0) return "";
  const cap = (text) => {
    let t = String(text);
    if (t.length > APPROVAL_ARG_CONTENT_CAP) {
      t = `${t.slice(0, APPROVAL_ARG_CONTENT_CAP)}\n… (${text.length - APPROVAL_ARG_CONTENT_CAP} chars omitted)`;
    }
    return t;
  };
  const rows = operations.map((op) => {
    const path = String(op.path || op.file || "");
    const verb = String(op.op || op.mode || "change");
    const head = `${verb} ${path}`.trim();
    let body = "";
    if (verb === "update") {
      const oldText = String(op.old_text ?? "");
      const newText = String(op.new_text ?? "");
      body = `<div class="approval-floater-op-label">from</div><pre class="approval-floater-op-body">${esc(cap(oldText))}</pre><div class="approval-floater-op-label">to</div><pre class="approval-floater-op-body">${esc(cap(newText))}</pre>`;
    } else if (op.content !== undefined) {
      body = `<pre class="approval-floater-op-body">${esc(cap(op.content))}</pre>`;
    }
    return `<div class="approval-floater-op">
      <div class="approval-floater-op-head">${esc(head)}</div>
      ${body}
    </div>`;
  });
  if (rows.length === 0) return "";
  return `<div class="approval-floater-args"><div class="approval-floater-args-label">Will write:</div>${rows.join("")}</div>`;
}

/* ─── DOM patching (morphdom) ─── */

// Patches `root`'s children to match `html`, diffing in place instead of
// rewriting via `root.innerHTML = html`. Because existing nodes are reused when
// their structure matches, focus, caret position, scroll offset, open
// <details>/menus, and any other live DOM state all survive a re-render without
// any snapshot/restore bookkeeping. This replaced the previous
// snapshotFocus/restoreFocus + snapshotScroll/restoreScroll pair.
//
// The HTML is parsed into a throwaway <div> and morphdom is called with
// `childrenOnly: true` so `root` itself is left alone and only its children are
// diffed against the wrapper's children. morphdom's own string and fragment
// entry paths collapse a multi-node input to its first element, which would
// silently drop every sibling after the first — wrapping in a real parent node
// preserves the full child list.
export function patch(root, html, options = {}) {
  if (!root) return;
  // Identical-HTML fast path (e2e audit F3): a re-render that produces the
  // same markup as the last patch is a no-op by definition — morphdom would
  // walk the tree and change nothing. Skipping it outright removes the DOM
  // churn window entirely (node hit-tests racing in-place diffs during heavy
  // token streaming defeated clicks on stable surfaces like the approval
  // floater and sidebar buttons), and saves the diff cost per frame. Keyed
  // per-root: several roots are patched per render cycle.
  //
  // `force` opts out: a nested root whose parent got patched directly (the
  // transcript section inside the chat pane) can have its DOM changed by the
  // PARENT's morph pass without its own bookkeeping hearing about it — here
  // the entry would answer "unchanged" about markup the DOM no longer shows.
  const last = lastPatchedHtml.get(root);
  if (!options.force && last === html) return;
  lastPatchedHtml.set(root, html);
  if (!html) {
    root.textContent = "";
    return;
  }
  const wrapper = document.createElement("div");
  wrapper.innerHTML = html;
  // Snapshot, BEFORE the diff: the live open state of keyed <details> (morphdom
  // re-imposes the template's state onto the SAME live nodes, so after the diff
  // the pre-diff value is gone) and the new markup's template intent (morphdom
  // consumes the wrapper — it adopts its nodes into root — so the wrapper is
  // empty by the time the diff has run). Booleans, never the element: a retained
  // element read after the diff answers with the template's state.
  const liveOpenBefore = new Map();
  for (const [key, el] of keyedDetails(root)) liveOpenBefore.set(key, el.open);
  const templateOpen = new Map();
  for (const [key, el] of keyedDetails(wrapper)) templateOpen.set(key, el.open);
  // Keyed diffing (opt-in per root): a `nodeKey(el)` function maps to
  // morphdom's getNodeKey so list-shaped children match by identity instead
  // of position — a reorder/insertion MOVES nodes instead of rewriting every
  // row after the insertion point (the sidebar's running session bubbling to
  // the top pairwise-mismatches every row below it). Roots without
  // nodeKey keep pure positional matching.
  const morphOptions = { ...options, childrenOnly: true };
  if (typeof options.nodeKey === "function") {
    morphOptions.getNodeKey = (el) =>
      el.nodeType === 1 ? options.nodeKey(el) : null;
    delete morphOptions.nodeKey;
  }
  // Operator-owned controls opt out of the diff entirely (see
  // LIVE_STATE_KEY_ATTR); any caller's own hook still runs for every other
  // element.
  const callerBeforeElUpdated = options.onBeforeElUpdated;
  morphOptions.onBeforeElUpdated = (fromEl, toEl) =>
    sameLiveStateControl(fromEl, toEl) ? false : callerBeforeElUpdated?.(fromEl, toEl);
  // Keep the root itself render-owned while allowing feature surfaces to mark
  // nested widget hosts whose children belong to a library such as xterm.
  morphdom(root, wrapper, morphOptions);
  // Post-diff rescan: morphdom retains the pre-diff live nodes and discards the
  // wrapper's, so the restore pass re-resolves the surviving elements by key —
  // one scan feeding both the restore and the next round's intent books.
  restoreUserToggledDetails(liveOpenBefore, templateOpen, keyedDetails(root));
}

const lastPatchedHtml = new WeakMap();

/* ─── Operator-owned controls across re-renders ─── */

// A control whose state is the OPERATOR's, not the template's: a typed answer
// in an approval card, a multi-select pick. morphdom re-imposes the template
// onto the live node on every patch, so such a control is reset mid-decision —
// an answer field emptied and its picks dropped while the run waits for the
// answer, from any unrelated paint (a stream frame, the next card of a
// question batch, a mid-run history reload).
//
// The opt-out is a KEY, not a blanket skip: a surface marks the control with
// `data-live-state-key`, and the patch leaves the node alone only while the
// incoming template carries the SAME key. A different key means the node was
// repurposed (the next approval reusing the slot), so the template wins and the
// stale answer cannot follow it into a new question.
//
// The <details> intent book below restores state after the diff; this skips
// the diff instead, so focus, caret and selection survive untouched.
const LIVE_STATE_KEY_ATTR = "data-live-state-key";

function sameLiveStateControl(fromEl, toEl) {
  const key = fromEl?.getAttribute?.(LIVE_STATE_KEY_ATTR);
  return !!key && key === toEl?.getAttribute?.(LIVE_STATE_KEY_ATTR);
}

/* ─── <details> open state across re-renders ─── */

// A native <details> inside a morph-diffed panel carries live DOM state the
// template doesn't know about: morphdom re-imposes the template's `open`
// attribute on every patch, so a disclosure the user toggled mid-stream (the
// reasoning trace, the Progress HUD's completed disclosure) snaps back within
// one animation
// frame — the toggle reads as broken exactly while a stream is painting.
//
// patch() therefore tracks intent per keyed <details> (data-details-key): when
// the template's open state for a key is UNCHANGED since the last patch but
// the live element's state differs, the user toggled it — restore their state
// after the diff. When the template intent CHANGES (the live reasoning trace
// auto-opens while the model thinks, folds once the answer starts), the
// template wins, so the auto-open/fold behaviors still fire. Renderers mark a
// user-togglable disclosure with detailsOpenAttr().
//
// Intent is keyed by the stable `data-details-key`, not by element identity
// and not by the patched root: the same details node is diffed by BOTH render
// paths (the full app render and the transcript-scoped streaming render —
// they operate on the same live DOM, just different root scopes), and morphdom
// reuses nodes across both. Per-root books would start empty on the first
// scoped patch after a full render and let the template steamroll the user's
// toggle; per-key books travel with the disclosure whichever path painted it
// last, and a diff that REPLACES the element under a key (index shifts, the
// live→persisted row handoff) re-resolves to the same entry instead of
// losing it.
//
// The parent patch of that pair carries an EMPTY transcript section (its
// children belong to the scoped patch), so its template has no entry for
// transcript keys — recording that absence would clobber the intent the
// scoped patch needs on its immediately following re-imposition. Only keys
// the template actually carries are written; keys still alive in the live DOM
// merely have their entry kept young (see the sweep below).
const DETAILS_INTENT_TAIL_EPOCHS = 128;
let detailsIntentEpoch = 0;
const detailsTemplateIntent = new Map(); // data-details-key -> { intent, seen }

// Keys the current template carries OPEN as a handoff carry (the
// live→persisted reasoning trace at run terminal — markCarriedDetailsKey is
// called by the renderer while building the template). Value is the epoch
// the mark was made at; marks older than a handful of patches are expired
// below.
const pendingCarriedDetails = new Map();

const CARRIED_MARK_TAIL_EPOCHS = 8;

/// Record that the template about to be patched carries a handoff-carried
/// <details> open under `key`. The next patch whose template closes the key
/// restores the carried open once (see restoreUserToggledDetails); after
/// that the row is owned by the intent book like any user expansion.
export function markCarriedDetailsKey(key) {
  pendingCarriedDetails.set(String(key), detailsIntentEpoch);
}

function expireCarriedDetailsMarks() {
  for (const [key, epoch] of pendingCarriedDetails) {
    if (detailsIntentEpoch - epoch > CARRIED_MARK_TAIL_EPOCHS) {
      pendingCarriedDetails.delete(key);
    }
  }
}

function keyedDetails(rootish) {
  const map = new Map();
  for (const el of rootish.querySelectorAll("details[data-details-key]")) {
    map.set(el.dataset.detailsKey, el);
  }
  return map;
}

/// Emit the attributes a user-togglable <details> needs: a stable key for
/// patch()'s intent tracker plus the template-default open state.
export function detailsOpenAttr(key, defaultOpen = false) {
  return ` data-details-key="${esc(String(key))}"${defaultOpen ? " open" : ""}`;
}

function restoreUserToggledDetails(liveOpenBefore, templateOpen, liveAfter) {
  detailsIntentEpoch++;
  expireCarriedDetailsMarks();
  for (const [key, el] of liveAfter) {
    const userOpen = liveOpenBefore.get(key);
    const recorded = detailsTemplateIntent.get(key);
    // Handoff-carry grace: the previous template carried this key OPEN (the
    // live→persisted reasoning handoff) and this one closes it now that the
    // one-shot carry is spent. The book read that open as template intent,
    // so the plain guard below sees a template CHANGE and would collapse
    // the row on the first refresh after the handoff — the exact snap-shut
    // the carry exists to prevent. Restore the carried open once, then let
    // the book own the row like any user expansion. An explicit user fold
    // between the two patches (userOpen false) loses the carry on purpose.
    if (pendingCarriedDetails.has(key) && templateOpen.has(key)) {
      if (templateOpen.get(key) === false && recorded?.intent === true && userOpen === true) {
        el.open = true;
        pendingCarriedDetails.delete(key);
      } else if (userOpen === false) {
        pendingCarriedDetails.delete(key);
      }
    }
    // Template intent unchanged + live state differs → the user toggled it
    // between renders; put their state back over the re-imposed default.
    if (
      userOpen !== undefined &&
      recorded !== undefined &&
      recorded.intent === templateOpen.get(key) &&
      el.open !== userOpen
    ) {
      el.open = userOpen;
    }
    // The disclosure is still in the live DOM — keep its entry young. Keys
    // whose element left the DOM (deleted message, switched thread) stop
    // refreshing and sweep out after DETAILS_INTENT_TAIL_EPOCHS patches.
    if (recorded !== undefined) recorded.seen = detailsIntentEpoch;
    if (templateOpen.has(key)) {
      detailsTemplateIntent.set(key, {
        intent: templateOpen.get(key),
        seen: detailsIntentEpoch,
      });
    }
  }
  sweepDetailsIntentBook(detailsTemplateIntent, detailsIntentEpoch);
}

/// Drop intent entries no live element has refreshed within the tail window —
/// the disclosure is gone from the DOM, so its entry is abandoned memory.
/// Keys that recur every render refresh `seen` (above) and never sweep.
/// Exported pure for the bounds tests; patch() feeds it the live book.
export function sweepDetailsIntentBook(book, currentEpoch) {
  for (const [key, entry] of book) {
    if (currentEpoch - entry.seen > DETAILS_INTENT_TAIL_EPOCHS) book.delete(key);
  }
  return book.size;
}

/// Open or close every keyed disclosure under `root` in place (the transcript's
/// expand-all / collapse-all controls). The flip is live-DOM-only — the intent
/// book's restore guard then re-imposes the swept state on every later patch,
/// exactly as it does for a hand toggle, so the sweep survives streams and
/// background refreshes without a re-render or any persisted state. Scoped to
/// the caller's root by contract: composer menus and panel traces are keyed
/// details too, and a sweep must not fold the picker the operator is holding
/// open. Returns how many disclosures were swept (0 on a missing root — the
/// header controls render on views with no transcript).
export function sweepTranscriptDetails(root, open) {
  if (!root) return 0;
  let count = 0;
  for (const el of root.querySelectorAll("details[data-details-key]")) {
    if (el.open !== open) {
      el.open = open;
      count++;
    }
  }
  return count;
}

/* ─── Shimmer placeholders ─── */

export function shimmerCards(count) {
  return Array.from({ length: count }, () =>
    `<div class="thread-card shimmer-card">
      <div class="shimmer-line w-60"></div>
      <div class="shimmer-line w-90"></div>
      <div class="shimmer-line w-40"></div>
    </div>`
  ).join("");
}

/* ─── Toasts ─── */

// `action`, when provided, is { label, onClick } and renders an inline button
// on the toast (e.g. "Run hidden. Undo"). The callback fires on click and the
// toast dismisses. Stored on a module map keyed by toast id so the toast object
// stays plain/serializable for the render path.
const toastActions = new Map();
// Per-toast dismiss timers. A coalesced repeat refreshes its toast instead of
// stacking a second one, so the old timer must be cancelled and re-armed —
// otherwise the refreshed toast would die on the FIRST call's schedule.
const toastTimers = new Map();

function toastTtl(type, action, message) {
  // Failure messages need longer to read; success/info vanish quickly. An
  // actionable toast lingers a bit longer so the user has time to click.
  const base = type === "bad" ? 5000 : action ? 6000 : 3000;
  // A failure message can carry a whole provider error after its colon.
  // Measured against the bounded toast from #1551: ~73 characters per
  // wrapped line at 13px inside min(560px, 100vw − 32px), and comfortable
  // reading runs ~15 chars/s — so 5000ms covers roughly 75 characters, which
  // every literal failure string fits. A few hundred characters of
  // interpolated error does not, so the window grows with the length it
  // actually needs, capped so a pathological dump cannot pin a toast to the
  // screen for ever.
  if (type === "bad" && message) {
    const lines = Math.ceil(String(message).length / 73);
    if (lines > 4) return Math.min(base + (lines - 4) * 800, 12000);
  }
  return base;
}

function armToastTimer(id, ttl) {
  clearTimeout(toastTimers.get(id));
  toastTimers.set(id, setTimeout(() => {
    toastTimers.delete(id);
    dismissToast(id);
  }, ttl));
}

export function showToast(message, type = "info", action) {
  // Normalize the legacy "error" type to "bad" — callers across action domains
  // pass "error", but the toast surface only styles bad/good/info/warn. Without
  // the mapping, those errors rendered as neutral info toasts: never announced
  // to screen readers (role=alert is gated on "bad") and auto-dismissed after
  // 3s. Normalizing here fixes every call site at once. "success" gets the
  // same guard (one drift site shipped styled as a plain toast until the
  // L4 sweep).
  if (type === "error") type = "bad";
  if (type === "success") type = "good";
  // Coalesce a repeat of a still-visible toast (same message + type) instead
  // of stacking pixel-identical entries: bursty saves from a double-fire
  // handler and polling loops re-render one toast with a ×N badge, moved to
  // the top of the stack with its dismiss timer refreshed. The stack cap
  // below stays as the backstop for distinct messages.
  const existing = state.toasts.find((t) => t.message === message && t.type === type);
  if (existing) {
    existing.count = (existing.count ?? 1) + 1;
    existing.createdAt = Date.now();
    state.toasts = [...state.toasts.filter((t) => t.id !== existing.id), existing];
    armToastTimer(existing.id, toastTtl(type, action, message));
    renderToasts();
    return;
  }
  const id = Date.now() + Math.random();
  state.toasts.push({ id, message, type, createdAt: Date.now() });
  if (action) toastActions.set(id, action);
  // Cap the stack so a burst of errors doesn't pile up off-screen.
  if (state.toasts.length > 3) state.toasts = state.toasts.slice(-3);
  renderToasts();
  armToastTimer(id, toastTtl(type, action, message));
}

function dismissToast(id) {
  state.toasts = state.toasts.filter((t) => t.id !== id);
  toastActions.delete(id);
  clearTimeout(toastTimers.get(id));
  toastTimers.delete(id);
  renderToasts();
}

function renderToasts() {
  let container = document.querySelector("#toastContainer");
  if (!container) {
    container = document.createElement("div");
    container.id = "toastContainer";
    container.className = "toast-container";
    // Announce toasts to assistive tech. The container is polite so a burst of
    // toasts doesn't interrupt; individual error toasts escalate to assertive.
    container.setAttribute("role", "status");
    container.setAttribute("aria-live", "polite");
    container.addEventListener("click", (event) => {
      const actionBtn = event.target.closest("[data-toast-action]");
      if (actionBtn) {
        const actionId = Number(actionBtn.dataset.toastAction);
        const action = toastActions.get(actionId);
        if (action) {
          action.onClick?.();
          dismissToast(actionId);
        }
        return;
      }
      const btn = event.target.closest("[data-dismiss-toast]");
      if (btn) dismissToast(Number(btn.dataset.dismissToast));
    });
    document.body.appendChild(container);
  }
  patch(container, state.toasts.map((toast) => {
    // Error toasts get role="alert" so they're announced immediately; others
    // inherit the container's polite live region. (`showToast` already
    // normalized the legacy "error" name to "bad" at entry, so testing the
    // canonical name here is sufficient.)
    const role = toast.type === "bad" ? `role="alert"` : "";
    const action = toastActions.has(toast.id)
      ? `<button type="button" class="toast-action" data-toast-action="${toast.id}">${esc(toastActions.get(toast.id).label)}</button>`
      : "";
    // Coalesced repeats render a small ×N counter instead of a second,
    // pixel-identical entry.
    const count = (toast.count ?? 1) > 1 ? `<span class="toast-count">×${toast.count}</span>` : "";
    return `
    <div class="toast toast-${esc(toast.type)}" ${role}>
      <span>${esc(toast.message)}${count}</span>
      <div class="toast-actions">${action}<button type="button" class="icon" data-dismiss-toast="${toast.id}" title="Dismiss" aria-label="Dismiss notification">×</button></div>
    </div>`;
  }).join(""));
}

/* ─── Error banner ─── */

/// The "Gateway down" banner (state/gateway-health.js flips state.gatewayDown
/// after consecutive health-check misses). A dead backend must never read as
/// a busy or empty one: this names the situation and offers the one-click
/// restart (any gateway_request runs the shell's ensure_available, which
/// respawns and health-polls the gateway). Rendered above every center-pane
/// view, beside renderErrorBanner.
///
/// The copy has to agree with the button beside it: this banner only paints
/// once the miss budget is spent, and every miss already ran the shell's
/// respawn, so automatic recovery has failed by now. Claiming it is still
/// handling the reconnect while asking for a manual restart would be two
/// contradictory claims in one line — so it states what is true: work is
/// paused, the app keeps retrying, and restarting is the escalation when that
/// does not work. Dismiss retires the surface for the rest of the outage — the
/// situation is already visible in the footer chip, and the next outage
/// speaks up again.
export function gatewayDownBanner() {
  if (!state.gatewayDown || isGatewayDownDismissed()) return "";
  return `<div class="gateway-down-banner" role="alert">
    <span class="gateway-down-glyph" aria-hidden="true">${icon("warning")}</span>
    <div class="gateway-down-body">
      <strong>Gateway is down</strong>
      <span>The desktop can't reach the OxAgent gateway on <code>${esc(state.baseUrl || "127.0.0.1:18789")}</code>. Streaming and actions are paused; OxAgent keeps retrying on its own every few seconds.</span>
    </div>
    <button type="button" class="gateway-down-dismiss" data-action="dismiss-gateway-down" title="Hide this until the gateway goes down again" aria-label="Dismiss gateway-down notice">Dismiss</button>
    ${state.clientMode ? "" : `<button type="button" class="gateway-down-restart" data-action="restart-gateway">Restart gateway</button>`}
  </div>`;
}

/// Whether the failure `state.error` describes is already on screen as a run's
/// own summary card. `swarmBanner()` / `routerBanner()` render that card only in
/// the chat tab, and only once the run has left its live state — so both
/// conditions matter, and neither alone would be honest.
function failureOwnedByRunSummary() {
  if (state.centerTab !== "chat") return false;
  const owned = [swarmForSession(), routerForSession()].some(
    (run) => run && run.status && !["launching", "running", "completed"].includes(run.status),
  );
  return owned;
}

export function renderErrorBanner() {
  if (!state.error) return "";
  // One failure, one surface. A failed swarm or Auto run writes `state.error`
  // in its terminal finalizer, and its own summary card already carries that
  // text plus a one-click Retry — so the global alert was a second, junior
  // surface for the same failure. It yields while the owning card is on
  // screen. The card is chat-tab chrome, so on any other tab this stays the
  // only thing reporting the failure, and a run that is still live has no
  // summary card yet: both cases keep the banner.
  if (failureOwnedByRunSummary()) return "";
  const canRetry = typeof state.lastFailedOp === "function";
  const launchArmed = getSwarmLaunchArmed(state.selectedSessionId);
  return `<div class="error-banner" role="alert">
    <span class="error-banner-icon">${icon("warning")}</span>
    <div class="error-banner-body">
      <strong>Something went wrong</strong>
      <span>${esc(state.error)}</span>
    </div>
    ${canRetry ? `<button type="button" class="error-banner-retry" data-action="retry-failed">Retry</button>` : ""}
    ${launchArmed ? `<button type="button" class="error-banner-retry" data-action="disarm-swarm-launch">Cancel launch</button>` : ""}
    <button type="button" class="icon" data-action="dismiss-error" title="Dismiss" aria-label="Dismiss">×</button>
  </div>`;
}

/* ─── Modal primitives ─── */

// The element that had focus immediately before a modal opened. Restored in
// closeModal() so keyboard users land back where they came from instead of
// falling off the bottom of the document — the WAI-ARIA dialog pattern. Only
// the most recent opener is tracked: showModal while a modal is already open
// (rare — nested confirm) re-snapshots, and the restore targets whatever
// focused the innermost modal.
let lastFocusedBeforeModal = null;

// Async modal loads ("Loading…" stub → fetch → re-render) must never
// resurrect a dialog the user dismissed while the fetch was in flight — the
// zombie-modal defect: close during the load and the late render reopens the
// modal on its own. Every content swap (showModal) and every close bumps this
// epoch; loading sites capture it after their stub render and drop the late
// render (or late error toast) when it went stale. A stale token also covers
// "a different modal opened meanwhile" — the single dialog means that can
// only have happened through a close or an intervening showModal.
let modalEpoch = 0;

/// Call immediately AFTER showModal(<loading stub>) and BEFORE the await.
/// Returns a token; pass it to modalLoadAlive() when the fetch settles.
export function beginModalLoad() {
  return modalEpoch;
}

/// True while nothing has swapped or closed the modal since beginModalLoad()
/// captured its token — i.e. the late render still belongs to the dialog the
/// user is looking at.
export function modalLoadAlive(token) {
  return token === modalEpoch;
}

export function showModal(body) {
  modalEpoch++;
  const freshOpen = !modal.open;
  // Snapshot the opener once, on the closed→open transition. A nested
  // showModal call (e.g. confirm over an open form modal) leaves the snapshot
  // pointing at the original trigger, so closing the inner modal returns focus
  // to the form, and closing the outer returns it to the page.
  if (freshOpen) lastFocusedBeforeModal = document.activeElement;
  // Capture what has focus before the swap — the innerHTML assignment below
  // destroys it, and the re-render branch needs to know it was a modal control
  // (vs. the page behind) and whether re-seating would yank a caret. The
  // predicate runs HERE, while the element is still connected: closest() on a
  // detached node returns null, so it can't be evaluated after the swap.
  const prevFocused = document.activeElement;
  const prevWasModalControl = Boolean(
    prevFocused &&
    typeof prevFocused.closest === "function" &&
    prevFocused.closest("#modal") &&
    !prevFocused.matches("input, textarea, select, [contenteditable]")
  );
  modalContent.innerHTML = `<section class="modal-sheet">${body}</section>`;
  if (freshOpen) {
    modal.showModal();
    // Mark the toast container inert while a modal is open so Tab can't escape
    // the dialog's focus trap to toast buttons (which are appended to <body>,
    // outside the dialog, and remain interactive otherwise). Removed on close.
    const toastContainer = document.querySelector("#toastContainer");
    if (toastContainer) toastContainer.inert = true;
    // Move focus into the modal. Native <dialog>.showModal() focuses the dialog
    // itself (or its first focusable child) on open, so snap to the first
    // focusable control. An element marked [autofocus] wins over the
    // first-in-DOM order — so a form whose first focusable control is the
    // header's close button (×) can still direct focus to its primary input
    // (matching the HTML autofocus contract).
    const focusable = modalContent.querySelector("[autofocus]")
      || modalContent.querySelector(
        "button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])"
      );
    if (focusable) {
      try {
        focusable.focus();
      } catch {
        // Some elements (e.g. disabled inputs surfaced during a loading state)
        // throw on focus — fall through to the dialog's default.
      }
    }
  } else {
    // A re-render of an already-open modal (async content swap after a data
    // load, or an interaction that re-paints the body, e.g. a wizard model-card
    // toggle). The swap just destroyed the previously focused node — if it was
    // a non-text control inside the modal (the × on a "Loading…" shell, a
    // clicked toggle), re-seat focus to the new content's first focusable so
    // the WAI-ARIA "focus stays inside the open dialog" contract survives the
    // swap. Text-entry controls (input/textarea/select/contenteditable) are
    // left alone — a swap mid-typing shouldn't yank the caret, and the
    // browser's focus trap keeps Tab inside the dialog either way.
    if (prevWasModalControl) {
      const focusable = modalContent.querySelector("[autofocus]")
        || modalContent.querySelector(
          "button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])"
        );
      if (focusable) {
        try {
          focusable.focus();
        } catch {
          // Fall through to the dialog's default.
        }
      }
    }
  }
}

// A single <dialog> hosts every modal, so a nested flow re-renders the dialog
// instead of stacking a second one. `modalLayers` records how to re-render the
// modal that was showing when a drill-down opened; closeModal() pops it to
// RETURN to that modal (dialog stays open) rather than closing everything.
// Provider/connection drill-downs push, as do the three Settings → Advanced
// power surfaces (Auto Routing, Workers, Archived Threads) when they open
// over the open Settings dialog; every other modal leaves the stack empty and
// its close path is unchanged.
const modalLayers = [];

/// Record how to re-render the currently showing modal, then open a nested
/// surface (usually via showModal). Call before the nested showModal; closing
/// that surface later returns to the recorded modal.
export function pushModalLayer(renderParent) {
  modalLayers.push(renderParent);
}

export function closeModal() {
  // Invalidate in-flight loading renders first — a close mid-load must win
  // over the late fetch resolution (the zombie-modal guard; see beginModalLoad).
  modalEpoch++;
  // Nested-modal return: the app has a single <dialog>, so a drill-down (e.g.
  // "Add model" from inside the Providers modal) re-renders it rather than
  // stacking dialogs. When that drill-down pushed a return layer (see
  // pushModalLayer), closing it — save or × — goes BACK to the modal it was
  // opened from instead of closing the whole dialog. The final-close
  // bookkeeping below (focus restore to the opener, pending-confirm clear,
  // toast inert) belongs to the outermost close only, so the pop path returns
  // before it. `renderParent` re-renders the parent fresh through showModal,
  // which re-seats focus inside the still-open dialog.
  if (modalLayers.length) {
    modalLayers.pop()();
    return;
  }
  modal.close();
  modalContent.innerHTML = "";
  // Re-enable the toast container (it was marked inert while the modal was
  // open to prevent focus escaping the dialog trap to toast buttons).
  const toastContainer = document.querySelector("#toastContainer");
  if (toastContainer) toastContainer.inert = false;
  // Return focus to whatever opened the modal. Without this the focus exits
  // the dialog and lands on <body>, forcing a keyboard user to Tab back to
  // where they were. If the original trigger was removed from the DOM during
  // the modal session (e.g. a session card that re-rendered), fall back to a
  // sensible target instead of leaving focus stranded on <body>.
  if (lastFocusedBeforeModal && typeof lastFocusedBeforeModal.focus === "function") {
    try {
      if (lastFocusedBeforeModal.isConnected) {
        lastFocusedBeforeModal.focus();
      } else {
        // The trigger was detached — focus the chat composer's textarea (the
        // most common post-modal landing zone) or the first focusable control
        // in the main app, so the user isn't stranded on <body>.
        const fallback = document.querySelector('textarea[data-input="draft"]')
          || document.querySelector("#app button, #app [href], #app input, #app select, #app [tabindex]:not([tabindex='-1'])");
        if (fallback) fallback.focus();
      }
    } catch {
      // focus() can throw on some element types — silently fall through.
    }
  }
  lastFocusedBeforeModal = null;
  // Drop any stashed confirm callback so a cancelled confirm modal can't fire
  // its onConfirm later (e.g. if the user cancelled Stop-swarm then submitted
  // some other form that re-opened a confirm slot). popPendingConfirm is the
  // same clear-and-return used by the submit path; calling it here is a no-op
  // when there was nothing pending.
  popPendingConfirm();
}

export function simpleModal(title, subtitle, form, { back = "" } = {}) {
  showModal(`${modalHead({ title, subtitle, back })}${form}`);
}

/// Build the standard modal header. Every modal in the app uses this same
/// layout: an optional eyebrow label, an <h2> title, an optional subtitle, and
/// a close button. Centralizing it guarantees the close button, title, and
/// subtitle stay consistent and keyboard-focusable across the ~14 modals.
/// Returns the HTML string (does not call showModal) so callers compose it into
/// their own body. `close: false` omits the × for the rare modal that must
/// have no dismiss control (loading stubs all ship with one).
///
/// Options:
///   title    — required <h2> text (escaped)
///   subtitle — optional <p class="subtitle"> text (escaped); omit for none
///   eyebrow  — optional <span class="eyebrow"> label above the title (escaped)
///   close    — include the close button (default true)
///   back     — optional return-control label naming the DESTINATION ("Back to
///              Settings"), rendered above the title. It carries the unchanged
///              close-modal action, so Back, ×, Esc, and a backdrop click all
///              funnel through closeModal — which pops the pushed return layer
///              when the surface was opened as a drill-down (see
///              pushModalLayer). A surface opened from a hint row has no layer
///              to pop and passes no label, so × closes the dialog as before.
export function modalHead({ title, subtitle, eyebrow, close = true, back = "" }) {
  const eyebrowHtml = eyebrow ? `<span class="eyebrow">${esc(eyebrow)}</span>` : "";
  const subtitleHtml = subtitle ? `<p class="subtitle">${esc(subtitle)}</p>` : "";
  const closeHtml = close ? `<button type="button" class="icon" data-action="close-modal" aria-label="Close">×</button>` : "";
  const backHtml = back
    ? `<button type="button" class="modal-back" data-action="close-modal">← ${esc(back)}</button>`
    : "";
  // The <h2> carries a stable id so the <dialog>'s aria-labelledby (set in
  // index.html) gives every modal an accessible name drawn from its title.
  // Without it a screen reader announces a nameless "dialog" and can't tell
  // Settings from Providers from Rename Thread in the dialog list.
  return `<div class="modal-head"><div>${backHtml}${eyebrowHtml}<h2 id="modalTitle">${esc(title)}</h2>${subtitleHtml}</div>${closeHtml}</div>`;
}

/// A modal error body with an in-place Retry button. The delegated click
/// handler re-invokes `action` with the current session, so a flaky gateway
/// leaves a retryable state instead of a vanished modal + transient toast
/// (the archive + context modals' former close-and-toast pattern).
export function modalLoadError(message, action, retryLabel = "Retry") {
  return `<div class="modal-load-error" role="alert">
    <p>${esc(message)}</p>
    <button type="button" class="primary" data-action="${esc(action)}">${esc(retryLabel)}</button>
  </div>`;
}

/// One settings card: a labeled row with a description on the left and a
/// control on the right. Shared by the global Settings modal (providers.js)
/// and the per-session Session Settings modal (session-settings.js) so the two
/// stay visually identical. `control` is pre-built HTML (a select, a segment
/// control, a number input, etc.); `meta` is optional extra markup under the
/// description (session-settings uses it for the effective-value + source
/// label and the reset button). `extraClass` adds a modifier (e.g.
/// `session-setting`). `label` and `desc` are escaped.
/// Place a floating dropdown (`position: fixed`, body-level, content already
/// rendered so its height is measurable): prefer just below the anchor, but
/// when the viewport can't hold it there, flip it to open upward from the
/// anchor's top edge instead. The composer sits at the bottom of the app
/// window, so the flip is the common case in practice — a below-the-anchor
/// dropdown would render off-screen. In the flipped position the height is
/// capped to the space above (the CSS max-height still applies below it), so
/// a short window can never push the list past the top of the viewport. The
/// width gets the same `edge` budget on the right: these containers declare
/// no CSS width, so a fixed-position shrink-to-fit box otherwise grows to the
/// viewport's right edge and lands its border flush on the window frame.
export function placeFloatingDropdown(container, { left, anchorTop, anchorBottom }) {
  const margin = 4;
  const edge = 8;
  const fitsBelow = anchorBottom + margin + container.offsetHeight <= window.innerHeight - edge;
  container.style.left = `${left}px`;
  // A CSS max-width on the container is the per-surface width policy (the
  // slash/mention listboxes cap themselves so one long row can't stretch the
  // menu toward the viewport edge); the viewport bound below is the outer
  // clamp. Inline style wins over the stylesheet, so the cap is re-applied
  // here — the narrower of the two always bounds the dropdown. The inline
  // read comes first: identical in the browser (where the stylesheet value
  // resolves through computed style) and testable where computed style
  // doesn't resolve.
  const cssCap = parseFloat(container.style.maxWidth) || parseFloat(getComputedStyle(container).maxWidth);
  const viewportBound = Math.max(120, window.innerWidth - left - edge);
  container.style.maxWidth = `${Number.isFinite(cssCap) && cssCap > 0 ? Math.min(viewportBound, cssCap) : viewportBound}px`;
  if (fitsBelow) {
    container.style.maxHeight = "";
    container.style.top = `${anchorBottom + margin}px`;
  } else {
    const spaceAbove = Math.max(120, anchorTop - margin - edge);
    container.style.maxHeight = `${spaceAbove}px`;
    container.style.top = `${Math.max(edge, anchorTop - margin - container.offsetHeight)}px`;
  }
}

// Deterministic slug id: the tip element is re-created on every render pass,
// but morphdom diffs by attributes, so a stable id keeps aria-describedby
// pointing at the same node instead of churning the DOM.
function settingTipSlug(label) {
  return String(label).toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}

// Keyboard-reachable tip affordance: the info button is in tab order and the
// global :focus-visible outline lands on it; the tip is a positioned child
// so one CSS rule covers both hover and keyboard focus. Native title= never
// shows on focus, which is why this primitive exists.
function settingTipMarkup(label, tip) {
  const id = `setting-tip-${settingTipSlug(label)}`;
  return `<span class="setting-label-row"><strong>${esc(label)}</strong><button type="button" class="setting-info" aria-describedby="${id}" aria-label="About ${esc(label)}" onkeydown="if (event.key === 'Escape') { this.blur(); event.preventDefault(); }"><span aria-hidden="true">i</span><span role="tooltip" class="setting-tip" id="${id}">${esc(tip)}</span></button></span>`;
}

export function settingsCard({ label, desc, control, meta = "", extraClass = "", tip = "" }) {
  const cls = extraClass ? `settings-card ${extraClass}` : "settings-card";
  const labelMarkup = tip ? settingTipMarkup(label, tip) : `<strong>${esc(label)}</strong>`;
  return `<div class="${cls}">
    <span class="setting-meta">${labelMarkup}<small>${esc(desc)}</small>${meta}</span>
    <span class="setting-control">${control}</span>
  </div>`;
}


/* ─── Right-click context menu ─── */

// Renders state.contextMenu into #threadContextMenu (created lazily, appended to
// <body> so it overlays above every pane — the docked nav rail, the chat
// workspace, and the operations panel — without being clipped by any of them).
// The menu's items come from the trigger: a thread card yields rename/archive/
// delete, a benchmark run card yields rerun/compare/hide/delete, etc. When
// state.contextMenu is null the element is removed so nothing lingers.
//
// Focus handling follows the WAI-ARIA menu pattern: on open, focus moves to the
// first menu item; on close, it returns to the card that opened the menu. A
// right-click doesn't move focus by itself, so without the restore step a
// keyboard user is stranded after picking an action. The trigger card is
// captured on the listener side (where event.target is trivially available) and
// passed in as state.contextMenu.trigger — the render path stays a pure render
// of state and never re-derives the trigger.
export function renderContextMenu() {
  let container = document.querySelector("#threadContextMenu");
  if (!state.contextMenu) {
    // Closing: return focus to the card that opened the menu before tearing
    // down, so keyboard users aren't stranded after picking an action. (The
    // render path here is a no-op refresh on every render pass.)
    const trigger = contextMenuTrigger;
    contextMenuTrigger = null;
    if (container) container.remove();
    if (trigger && typeof trigger.focus === "function") {
      try {
        trigger.focus();
      } catch {
        // The trigger card may have been re-rendered away (e.g. the list it
        // lived in refreshed) — silently fall through.
      }
    }
    return;
  }
  // Adopt the trigger from state on the open render. Held in a module-level
  // slot so a re-render of an already-open menu (e.g. the list behind it
  // refreshed) doesn't lose the original trigger, and so the close path can
  // restore focus even after state.contextMenu is cleared. Setting justOpened
  // here ensures the focus-into-menu step fires exactly once per open.
  if (!contextMenuTrigger && state.contextMenu.trigger) {
    contextMenuTrigger = state.contextMenu.trigger;
    justOpened = true;
  }
  if (!container) {
    container = document.createElement("div");
    container.id = "threadContextMenu";
    container.className = "context-menu";
    // Announce the menu to assistive tech. The menu items themselves are
    // <button role="menuitem">s and carry the focusable, activatable
    // semantics; the container gets role=menu so screen readers announce
    // the grouping.
    container.setAttribute("role", "menu");
    // Inside <main> (not body): the region rule requires page content to sit
    // in a landmark, and position:fixed is viewport-relative either way.
    (document.querySelector("main") || document.body).appendChild(container);
  }
  const { x = 0, y = 0, items = [] } = state.contextMenu;
  patch(container, renderMenuTree(items));
  // Clamp so a right-click near the viewport's edge doesn't push the menu
  // off-screen. Patching first lets the clamp use the menu's real rendered
  // height (everything here is synchronous — nothing paints mid-way); the
  // menu's max-height + overflow-y keeps a tall flat list scrollable.
  container.style.left = `${Math.max(8, Math.min(x, window.innerWidth - container.offsetWidth - 8))}px`;
  container.style.top = `${Math.max(8, Math.min(y, window.innerHeight - container.offsetHeight - 8))}px`;
  // Move focus into the menu on the open render (when we just adopted the
  // trigger). The first interactive item gets focus so navigation starts at the
  // top of the list — matching native context menus. Only on open, not every
  // re-render, so a background list refresh doesn't yank focus back mid-use.
  if (justOpened) {
    justOpened = false;
    const firstItem = container.querySelector("button");
    if (firstItem) {
      try {
        firstItem.focus();
      } catch {
        // No focusable item (e.g. menu is all separators) — leave focus alone.
      }
    }
  }
}

// Module-local mirror of the open trigger + an "open this render" flag. The
// flag is set when we adopt a fresh trigger from state and consumed once so
// focus moves into the menu exactly once per open.
let contextMenuTrigger = null;
let justOpened = false;

/* ─── App settings menu + shared menu item lists ─── */

const SETTINGS_MENU_KEY = "app-settings";

// The single source of truth for app-level settings actions. Owned by the
// sidebar navbar gear so settings live in exactly one place — the chat/
// benchmark header overflow menu intentionally does not duplicate these.
// The gear itself stays a route-maker, not a knob-panel: theme, pairing,
// and updates render in Settings → Basic, so they don't appear here (the
// simplification audit's second gear slim — one home per control).
function settingsMenuItems() {
  // The gateway tools are dev-only: the bundled binary must be the dev
  // fallback (see src-tauri is_dev_build). Populated at startup and refreshed
  // whenever this menu opens; hidden in packaged builds where there's no
  // source tree to rebuild from. The staleness suffix is the reminder that
  // the RUNNING gateway can predate the source the agent just edited —
  // rechecked on every menu open (dev_gateway_freshness).
  const gatewayItems = state.canRebuild
    ? [
        `<button type="button" role="menuitem" data-action="rebuild-gateway" data-menu-item>Rebuild Gateway…${state.gatewayStale ? " (source changed)" : ""}</button>`,
        `<button type="button" role="menuitem" data-action="gateway-restart" data-menu-item>Restart Gateway</button>`,
      ]
    : [];
  return [
    `<button type="button" role="menuitem" data-action="settings" data-menu-item>Settings…</button>`,
    `<button type="button" role="menuitem" data-action="providers" data-menu-item>Providers…</button>`,
    `<button type="button" role="menuitem" data-action="show-skills" data-menu-item>Agent Skills…</button>`,
    `<button type="button" role="menuitem" data-action="about" data-menu-item>About OxAgent</button>`,
    `<hr>`,
    `<button type="button" role="menuitem" data-action="show-shortcuts" data-menu-item>Keyboard Shortcuts…</button>`,
    ...gatewayItems,
  ].filter(Boolean);
}

/// The single item list for a project group, shared by the right-click menu
/// (contextMenuItems in actions.js) and the group-header kebab so the two
/// surfaces can't drift (the D9 pattern). A project is a grouping concept
/// (not a server entity), so every action here is frontend-only or reuses a
/// session-level command on the group's root path; pin/collapse state mirror
/// the group-header buttons.
export function projectGroupMenuItems(projectRoot) {
  const pinned = state.pinnedProjects.has(projectRoot);
  const collapseKey = `project:${projectRoot}`;
  const collapsed = state.collapsedProviderGroups.has(collapseKey);
  return [
    { action: "create-session-here", label: "New Thread here", dataset: { "project-root": projectRoot } },
    { action: "toggle-pinned-project", label: pinned ? "Unpin Project" : "Pin Project", dataset: { "project-root": projectRoot } },
    // The session's Show in Finder takes the same `path` dataset the thread
    // menu uses (actions/sessions.js reveal-workspace) — here the project
    // root IS the path.
    { action: "reveal-workspace", label: "Show in Finder…", dataset: { path: projectRoot } },
    "hr",
    { action: "toggle-provider-group", label: collapsed ? "Expand Project" : "Collapse Project", dataset: { provider: collapseKey } },
  ];
}

/// The single item list for a thread, shared by the rail card kebab
/// (open-thread-menu) and the right-click context menu (contextMenuItems in
/// actions.js) so the two surfaces can't drift (audit D9). The union covers
/// everything a thread can do: rename/archive/workspace/session-settings when
/// active, checkpoints, project memory, skills, and the danger delete — the
/// same set regardless of which menu the user found.
/// The Inbox… menu label with the pending-count badge (card 74): "Inbox… (2)"
/// when the poller knows of pending items, plain "Inbox…" otherwise.
function inboxMenuLabel(sessionId) {
  const pending = state.inboxPending?.[sessionId] ?? 0;
  return pending > 0 ? `Inbox… (${pending})` : "Inbox…";
}

export function threadMenuItems(sessionId) {
  const isActive = sessionId === state.selectedSessionId;
  const s = { session: sessionId };
  const filter = (items) => items.filter(Boolean);
  // A fold-out tree, shared by the right-click menu and both kebabs: the
  // frequent actions and the session id stay top-level and the long tail
  // tucks behind labelled fold-outs (see renderMenuTree). Every leaf is
  // reachable from every surface; flattenMenuItems is the parity contract's
  // enumerate.
  return filter([
    { action: "rename-session", label: "Rename Thread", dataset: s },
    // The obvious id affordance: one click from the same menu that renames
    // the thread — not tucked behind Export (the exportModal keeps its copy
    // row as the export flow's own convenience).
    { action: "copy-session-id", label: "Copy Session ID", dataset: s },
    // — a new thread bound to the same
    // workspace, seeded with the transcript up to the last completed turn.
    { action: "fork-session", label: "Fork Thread…", dataset: s },
    { action: "archive-session", label: "Archive Thread", dataset: s },
    isActive ? { action: "session-settings", label: "Session Settings…", dataset: s } : null,
    {
      group: "Conversation",
      items: filter([
        // Raw prompt surgery on the session — same class as Full
        // Access/Compact in the overflow menu.
        { action: "open-system-prompt-modal", label: "System Prompt…", dataset: s },
        // Bench Mode's alternate path: the composer's Agents footer carries
        // no Bench pill anymore, so this menu item is the toggle's home —
        // reachable from non-selected rows too. The armed state still shows
        // as the bench hint bar above the composer.
        { action: "toggle-benchmark-mode", label: "Bench Mode", dataset: s },
        // Operator-driven context compaction (POST /sessions/:id/compact) —
        // context-janitor territory, not a conversation action. Fires
        // directly with a live toast — no confirm dialog — so the label
        // carries no ellipsis (the "…" belongs to the confirm-gated sentence
        // buttons: Clear Conversation…, Purge now…, Clear…).
        isActive ? { action: "compact-session", label: "Compact Conversation", dataset: s } : null,
        // Truncate the transcript only (the `/clear` slash command's desktop
        // sibling — goal, settings, and work state survive). Destructive-lite:
        // confirmed before it fires, unlike the hard Delete below.
        { action: "clear-conversation", label: "Clear Conversation…", dataset: s },
      ]),
    },
    {
      group: "Workspace & Access",
      items: filter([
        isActive ? { action: "workspace", label: "Workspace…", dataset: s } : null,
        // Full Access — the composed master toggle (unattended + full-access).
        // Opens the consent modal; the red header pill shares the action.
        isActive ? { action: "full-access", label: "Full Access…", dataset: s } : null,
      ]),
    },
    {
      group: "Transfer & Tools",
      items: [
        // The single transfer entry (menu consolidation, ui-ux):
        // the old Transfer & Export group — JSON export, two markdown forms —
        // collapsed behind one Export… modal. Save/copy Markdown is the
        // primary path; the lossless JSON export lives one click deeper in
        // exportModal.
        { action: "open-export-modal", label: "Export Thread…", dataset: s },
        // The operator long tail — workspace history, automation reads, and
        // the review surfaces — tucks behind one drill-down. Frequency
        // doesn't justify first-level placement (the simplification audit's
        // Advanced ethos); every action stays one click deeper via
        // moreToolsModal.
        { action: "open-more-tools", label: "More tools…", dataset: s },
      ],
    },
    "hr",
    { action: "delete-session", label: "Delete Thread", dataset: s, danger: true },
  ]);
}

/// The "More tools…" drill-down body — the thread menu's operator long tail:
/// workspace history (checkpoints/undo/diff/memory/reveal), automation reads
/// (consults/schedules/inbox/guidance), and the review surfaces
/// (feedback/approved-prefixes). Same { action, dataset } leaves as the old
/// menu groups, rendered as modal buttons — every action replaces this modal
/// (its handler opens the real surface) or toasts from a confirm.
export function moreToolsModal(sessionId) {
  const s = `data-session="${esc(sessionId)}"`;
  const sessionRow = state.sessions?.find((x) => x.session_id === sessionId);
  const reveal = sessionRow?.project_root
    ? `<button type="button" class="tool-list-btn" data-action="reveal-workspace" ${s} data-path="${esc(sessionRow.project_root)}">Show in Finder…</button>`
    : "";
  // Buttons carry literal data-action attributes (not an interpolating
  // helper) so the delegated-actions drift guard keeps a static emission
  // source for every handler here.
  simpleModal(
    "More Tools",
    "Workspace history, automation, and review surfaces for this thread.",
    `<div class="settings-list tool-list">
      <div class="tool-list-group"><h3>Workspace & Files</h3>
        <button type="button" class="tool-list-btn" data-action="checkpoints" ${s}>Checkpoints…</button>
        <button type="button" class="tool-list-btn" data-action="project-memory" ${s}>Project Memory…</button>
        <button type="button" class="tool-list-btn" data-action="undo-last-edit" ${s}>Undo Last Edit…</button>
        <button type="button" class="tool-list-btn" data-action="diff-last-edit" ${s}>Diff Last Edit…</button>
        ${reveal}
      </div>
      <div class="tool-list-group"><h3>Automation & Tools</h3>
        <button type="button" class="tool-list-btn" data-action="consults" ${s}>Consults…</button>
        <button type="button" class="tool-list-btn" data-action="scheduled-tasks" ${s}>Scheduled Tasks…</button>
        <button type="button" class="tool-list-btn" data-action="inbox" ${s}>${esc(inboxMenuLabel(sessionId))}</button>
        <button type="button" class="tool-list-btn" data-action="open-guidance-modal" ${s}>Guidance…</button>
      </div>
      <div class="tool-list-group"><h3>Review</h3>
        <button type="button" class="tool-list-btn" data-action="open-feedback-modal" ${s}>Feedback…</button>
        <button type="button" class="tool-list-btn" data-action="open-approved-prefixes" ${s}>Always-Allowed Commands…</button>
      </div>
    </div>`,
  );
}

/// The "Export Thread…" modal — the thread menu's single transfer entry
/// (menu consolidation, ui-ux): the old four-item Transfer &
/// Export group (JSON export, two markdown forms, session id) became one
/// menu row; the individual forms live here, Markdown first. Buttons reuse
/// the old menu actions verbatim, so the handlers — and their tests — are
/// unchanged; only the surface moved.
export function exportModal(sessionId) {
  const s = `data-session="${esc(sessionId)}"`;
  simpleModal(
    "Export Thread",
    "Save or copy this thread's transcript.",
    `<div class="settings-list tool-list">
      <div class="tool-list-group"><h3>Markdown</h3>
        <button type="button" class="tool-list-btn" data-action="export-thread-markdown" ${s}>Save Markdown</button>
        <button type="button" class="tool-list-btn" data-action="copy-transcript-markdown" ${s}>Copy Markdown</button>
      </div>
      <div class="tool-list-group"><h3>Other formats</h3>
        <button type="button" class="tool-list-btn" data-action="export-session" ${s}>Save JSON (metadata + full transcript)</button>
      </div>
      <div class="tool-list-group"><h3>Details</h3>
        <button type="button" class="tool-list-btn" data-action="copy-session-id" ${s}>Copy Session ID</button>
      </div>
    </div>`,
  );
}

/// Renders one shared-menu item ({ action, label, dataset, danger }) as a
/// kebab-style `<button role="menuitem" data-menu-item>`. dataset keys are
/// kebab-cased (data-messageIndex would be lowercased by the parser and never
/// Reach dataset.messageIndex — the round-trip fix). The kebab
/// renderers (runCardActions, definitionCardActions) and the
/// shared item lists (threadMenuItems, benchmarkRunMenuItems,
/// benchmarkDefinitionMenuItems) all render through this so the button shape
/// and the dataset round-trip can't drift either.
export function menuItemButton(item) {
  return `<button type="button" role="menuitem" class="${item.danger ? "danger" : ""}" data-action="${esc(item.action)}" data-menu-item ${
    item.dataset
      ? Object.entries(item.dataset).map(([k, v]) => `data-${k.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}="${esc(String(v))}"`).join(" ")
      : ""
  }>${esc(item.label)}</button>`;
}

/* ─── Menu fold-out groups (shared item trees) ─── */

/// Flatten a shared item tree to its leaf entries (dropping the "hr"
/// separators), preserving order. The parity contract and the kebab/context
/// "every action reachable" assertions enumerate the union through this, so a
/// sectioned list can never hide an action from the flattened set.
export function flattenMenuItems(items) {
  const flat = [];
  for (const item of items || []) {
    if (item && typeof item === "object" && !Array.isArray(item) && item.group) {
      flat.push(...flattenMenuItems(item.items).filter((i) => i !== "hr"));
    } else if (item !== "hr") {
      flat.push(item);
    }
  }
  return flat;
}

/// Render a shared item tree ({ action/label/... } leaves, "hr" separators,
/// { group, items } sections) for any surface — the floating right-click
/// menu, the rail card kebab, and the card kebabs. A group renders as a
/// click-open fold-out (`<details class="menu-group">`) whose summary is a
/// labeled row: the frequent actions stay top-level and the long tail reads
/// as two rows instead of a flat wall. The fold is click-open, never
/// hover-open — a hover submenu inside the scrolling thread list clipped and
/// trapped the expanded card menu — and the summary is exempt from the
/// click-anywhere-closes-menu dismissal (actions.js), so opening it is not a
/// pick. Open state rides the shared details intent book via
/// data-details-key, so a background re-render (stream frame, list refresh)
/// never snaps a held-open group shut. `flattenMenuItems` remains the parity
/// contract's enumerate: group leaves stay in the DOM when folded, so every
/// action stays reachable-from and assertable-on every surface.
export function renderMenuTree(items) {
  const out = [];
  for (const item of items || []) {
    if (item === "hr") {
      out.push(`<hr role="separator">`);
    } else if (item && typeof item === "object" && !Array.isArray(item) && item.group) {
      out.push(menuGroupHtml(item));
    } else {
      out.push(menuItemButton(item));
    }
  }
  return out.join("");
}

/// One fold-out group: a summary row (chevron + label + leaf count) over the
/// group's leaf buttons. Groups with no leaves render nothing — an empty
/// disclosure would read as a dead row.
function menuGroupHtml(item) {
  const leaves = (item.items || []).filter((leaf) => leaf !== "hr");
  if (!leaves.length) return "";
  return `<details class="menu-group" ${detailsOpenAttr(menuGroupKey(item.group), false)}>
    <summary role="menuitem" aria-haspopup="true" data-menu-group title="${esc(item.group)} — ${leaves.length} actions">
      <span class="menu-group-chevron" aria-hidden="true">${icon("chevron-down")}</span>
      <span class="menu-group-name">${esc(item.group)}</span>
      <span class="menu-group-count" aria-hidden="true">${leaves.length}</span>
    </summary>
    <div class="menu-group-items">${leaves.map(menuItemButton).join("")}</div>
  </details>`;
}

/// Stable intent-book key for a group fold — derived from the label so the
/// same group keeps its open state across surfaces and re-renders without
/// every list having to mint explicit keys.
function menuGroupKey(label) {
  return `menugroup:${String(label).toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "")}`;
}

/// The single item list for a benchmark RUN card — the union shared by the
/// card kebab (runCardActions in lab-panel.js, which hides the scorecard
/// item because the primary button covers it) and the right-click context
/// menu (contextMenuItems in actions.js), so the two surfaces can't drift
/// (the D9 pattern, benchmark domain —; thread precedent #451).
export function benchmarkRunMenuItems(runId) {
  const inComparison = state.comparisonRunIds.includes(runId);
  const hidden = isBenchmarkRunHidden(runId);
  return [
    { action: "scorecard", label: "View Scorecard", dataset: { run: runId } },
    { action: "open-run-compare", label: "Compare artifacts side by side", dataset: { run: runId } },
    { action: "rename-benchmark-run", label: "Rename…", dataset: { run: runId } },
    { action: "rerun-benchmark", label: "Re-run", dataset: { run: runId } },
    inComparison
      ? { action: "remove-from-comparison", label: "Remove from comparison", dataset: { run: runId } }
      : { action: "add-to-comparison", label: "Compare…", dataset: { run: runId } },
    hidden
      ? { action: "unhide-benchmark-run", label: "Unhide", dataset: { run: runId } }
      : { action: "hide-benchmark-run", label: "Hide", dataset: { run: runId } },
    "hr",
    { action: "delete-benchmark-run", label: "Delete", dataset: { run: runId }, danger: true },
  ];
}

/// The single item list for a benchmark DEFINITION card — same contract as
/// [`benchmarkRunMenuItems`]; the kebab (definitionCardActions in
/// definition.js) hides the run item because its primary button is "Run".
/// Accepts the benchmark object (kebab) or its id (context menu — the
/// data-benchmark attribute) so both surfaces resolve the same list.
/// `locked` overrides the state-derived lock (the kebab's explicit param);
/// omit it to derive from `definitionHasRuns`.
export function benchmarkDefinitionMenuItems(benchmark, locked = null) {
  const id = typeof benchmark === "string" ? benchmark : benchmark?.benchmark_id;
  if (!id) return [];
  const isLocked = locked ?? definitionHasRuns(id);
  return [
    { action: "view-benchmark-definition", label: "View Definition", dataset: { benchmark: id } },
    isLocked
      ? { action: "duplicate-benchmark", label: "Edit a copy…", dataset: { benchmark: id } }
      : { action: "edit-benchmark", label: "Edit…", dataset: { benchmark: id } },
    { action: "duplicate-benchmark", label: "Duplicate", dataset: { benchmark: id } },
    { action: "run-benchmark", label: "Run…", dataset: { benchmark: id } },
    ...(isLocked
      ? [{ action: "delete-benchmark-runs", label: "Delete runs…", dataset: { benchmark: id }, danger: true }]
      : []),
    "hr",
    { action: "delete-benchmark-def", label: "Delete", dataset: { benchmark: id }, danger: true },
  ];
}

/// The single item list for a SKILL card — same contract as the benchmark
/// lists; the kebab (skillCardActions in skills.js) hides the view item
/// because its primary button is "View". Only workspace-scope skills are
/// editable/deletable (the operator owns the filesystem there; bundled/user
/// copies are toggle-only).
export function skillMenuItems(skill, scope) {
  const name = typeof skill === "string" ? skill : skill?.name;
  if (!name) return [];
  const skillScope = scope ?? skill?.scope;
  const canManage = !skillScope || skillScope === "workspace";
  return [
    { action: "show-skill", label: "View", dataset: { skill: name } },
    ...(canManage
      ? [
          { action: "edit-skill", label: "Edit…", dataset: { skill: name } },
          "hr",
          { action: "delete-skill", label: "Delete", dataset: { skill: name }, danger: true },
        ]
      : []),
  ];
}

/// The app-level settings trigger — a labeled pill that lives in the sidebar
/// FOOTER (DeepSeek foot area), so app settings and the chat header's "⋯"
/// thread menu are visually and conceptually separate. `upward` flips the
/// dropdown above the pill (the footer sits at the bottom of the sidebar).
export function appSettingsMenu(upward = false, compact = false) {
  const items = settingsMenuItems();
  const menu = state.menuOpen === SETTINGS_MENU_KEY
    ? `<div class="overflow-menu${upward ? " overflow-menu--up" : ""}" data-menu role="menu" aria-label="Settings menu">${items.join("")}</div>`
    : "";
  // compact: icon-only trigger for the collapsed activity rail (the labeled
  // sidebar-tool variant doesn't fit the 44px rail).
  const trigger = compact
    ? `<button type="button" class="activity-rail-item" data-action="toggle-menu" data-menu="${SETTINGS_MENU_KEY}" aria-label="Settings" title="Settings" aria-haspopup="menu">${icon("settings")}</button>`
    : `<button type="button" class="sidebar-tool sidebar-settings-trigger" data-action="toggle-menu" data-menu="${SETTINGS_MENU_KEY}" aria-label="Settings" title="Settings">${icon("settings")}<span class="tool-label">Settings</span></button>`;
  return `<div class="menu-wrap${upward ? " menu-wrap--up" : ""}">
    ${trigger}
    ${menu}
  </div>`;
}

// Replaces native confirm(). `destructive` true → danger styling. onConfirm is
// stashed in pendingConfirm and popped by the submit handler. `message` is
// always escaped; pass `bodyHtml` for pre-rendered rich content (e.g. release
// notes) that renders below the message — it is NOT escaped, so the caller is
// responsible for sanitizing/escaping user-controlled content within it.
export function confirmModal({ title = "Confirm", message, bodyHtml = "", confirmLabel = "Confirm", destructive = false, onConfirm }) {
  pendingConfirm = onConfirm;
  const confirmClass = destructive ? "danger" : "primary";
  showModal(`${modalHead({ title })}
    <form data-form="confirm">
      <div class="confirm-body">
        <span class="confirm-icon ${destructive ? "danger" : ""}">${destructive ? icon("warning") : "?"}</span>
        <p>${esc(message)}</p>
      </div>
      ${bodyHtml}
      <div class="confirm-actions">
        <button type="button" data-action="close-modal" autofocus>Cancel</button>
        <button class="${confirmClass}" type="submit">${esc(confirmLabel)}</button>
      </div>
    </form>`);
}

// Holds the onConfirm callback between confirmModal() and the submit handler.
let pendingConfirm = null;

export function popPendingConfirm() {
  const cb = pendingConfirm;
  pendingConfirm = null;
  return cb;
}
