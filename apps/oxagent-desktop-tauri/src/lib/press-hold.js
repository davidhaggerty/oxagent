// Press-and-hold for a control that is ALSO a plain click action: holding the
// pointer (~450ms) reaches the control's SECOND meaning instead of its click.
//
// Two shapes share this plumbing and its contracts:
//
// - A composer-menu summary (`summary[data-press-hold]`, the Autonomous
//   toggle): a short click runs the action through the normal data-action
//   dispatcher; a hold, right-click (contextmenu), or ArrowDown/ArrowUp opens
//   the menu instead.
// - A button with `data-hold-action="<delegated action>"` (the mid-run Send):
//   a short click is the ordinary press; a hold fires that delegated action as
//   a bubbling `hold-action` CustomEvent, whose `detail.action` names it. The
//   button carries no meaning of its own — the owner of the action decides
//   what the hold does, so a second hold meaning never needs new plumbing.
//
// The contract with the click dispatcher is one flag: after a hold or right-
// click has fired, the very next click on that control is swallowed
// (preventDefault + stopPropagation, capture phase) so releasing the hold does
// not also run the click action. A pointer drag past the slop radius cancels
// the hold — that gesture is a scroll or a text selection, not a hold.
// `toggle` events keep `aria-expanded` honest for as long as the attribute
// survives (a patch may restamp it from the template; focus moving INTO the
// open menu is the durable signal).

const HOLD_MS = 450;
const SLOP_PX = 8;

let wired = false;
let holdTimer = null;
let holdTarget = null;
let holdOrigin = null;
let suppressClick = false;

function summaryFrom(event) {
  return event.target?.closest?.("summary[data-press-hold]") || null;
}

function holdActionButtonFrom(event) {
  return event.target?.closest?.("button[data-hold-action]") || null;
}

function openMenu(summary) {
  const details = summary.closest("details");
  if (!details || details.open) return;
  details.open = true;
  summary.setAttribute("aria-expanded", "true");
}

/// Announce a completed hold on a `data-hold-action` button. The delegated
/// action table owns what it means; this module only knows when it happened.
function fireHoldAction(button) {
  const action = button.dataset.holdAction;
  if (!action) return;
  button.dispatchEvent(
    new CustomEvent("hold-action", { bubbles: true, detail: { action } }),
  );
}

function cancelHold() {
  clearTimeout(holdTimer);
  holdTimer = null;
  holdTarget = null;
  holdOrigin = null;
}

/// Wire the global listeners once (idempotent — safe to call from any boot
/// path). Capture phase throughout: the hold must resolve before the click
/// dispatcher's bubble-phase handler can act on the synthesized click.
export function wirePressHold() {
  if (wired) return;
  wired = true;

  document.addEventListener("pointerdown", (event) => {
    const summary = summaryFrom(event);
    const button = summary ? null : holdActionButtonFrom(event);
    if (!summary && !button) return;
    // A right or middle press on a hold button belongs to the platform menu,
    // never to the hold — only the primary button presses a primary action.
    if (button && event.pointerType === "mouse" && event.button !== 0) return;
    const x = Number.isFinite(event.clientX) ? event.clientX : 0;
    const y = Number.isFinite(event.clientY) ? event.clientY : 0;
    holdTarget = summary || button;
    holdOrigin = { x, y };
    holdTimer = setTimeout(() => {
      holdTimer = null;
      const target = holdTarget;
      holdTarget = null;
      if (!target || !target.isConnected) return;
      suppressClick = true;
      if (target.tagName === "SUMMARY") openMenu(target);
      else fireHoldAction(target);
    }, HOLD_MS);
  }, true);

  document.addEventListener("pointermove", (event) => {
    if (!holdTarget) return;
    const dx = (event.clientX ?? holdOrigin.x) - holdOrigin.x;
    const dy = (event.clientY ?? holdOrigin.y) - holdOrigin.y;
    if (dx * dx + dy * dy > SLOP_PX * SLOP_PX) cancelHold();
  }, true);

  document.addEventListener("pointerup", cancelHold, true);
  document.addEventListener("pointercancel", cancelHold, true);

  document.addEventListener("contextmenu", (event) => {
    const summary = summaryFrom(event);
    if (!summary) return;
    event.preventDefault();
    suppressClick = true;
    openMenu(summary);
  }, true);

  document.addEventListener("click", (event) => {
    if (!suppressClick) return;
    suppressClick = false;
    if (summaryFrom(event) || holdActionButtonFrom(event)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }, true);

  // Keyboard parity for the hold: the arrow keys open the menu and put focus
  // on its first control, so the roster editor is reachable without a
  // pointer. Enter/Space stay native (they synthesize a click, which the
  // dispatcher routes to the toggle action). A `data-hold-action` button's
  // keyboard path is the action owner's own binding (the mid-run Send keeps
  // ⌘Enter = Steer), because "hold" has no key.
  document.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const summary = summaryFrom(event);
    if (!summary) return;
    event.preventDefault();
    openMenu(summary);
    const first = summary.parentElement?.querySelector(
      ".composer-menu-popover button, .composer-menu-popover select, .composer-menu-popover input",
    );
    first?.focus();
  });

  document.addEventListener("toggle", (event) => {
    const details = event.target;
    if (details?.tagName !== "DETAILS") return;
    const summary = details.querySelector("summary[data-press-hold]");
    if (summary) summary.setAttribute("aria-expanded", String(details.open));
  }, true);
}
