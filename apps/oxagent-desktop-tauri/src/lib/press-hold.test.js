// The press-hold contract (lib/press-hold.js) for a control that is also a
// click action. Two shapes share it:
//   - a composer-menu summary (the Autonomous pill): a short click stays a
//     click (no open, nothing suppressed); holding past the threshold opens
//     the menu and swallows the click that follows the release (neither
//     toggling the mode nor re-closing); a drag past the slop radius cancels
//     the hold (it's a scroll, not a hold); right-click (contextmenu) opens
//     the menu; ArrowDown opens the menu and focuses its first control
//     (keyboard parity); the details' toggle events keep the summary's
//     aria-expanded honest.
//   - a button with `data-hold-action` (the mid-run Send): the same threshold,
//     slop, and click swallow, but the hold announces a `hold-action` event
//     naming the action instead of opening anything — what it MEANS belongs to
//     the action's owner, so a second hold meaning never needs new plumbing. A
//     non-primary mouse press stays the platform menu's.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { wirePressHold } from "./press-hold.js";

function mount() {
  document.body.innerHTML = "";
  const root = document.createElement("div");
  root.innerHTML = `
    <details class="composer-menu">
      <summary data-press-hold data-action="set-autonomous" aria-haspopup="menu">◍</summary>
      <div class="composer-menu-popover" role="menu">
        <button type="button" data-action="set-autonomous">On</button>
      </div>
    </details>`;
  document.body.append(root);
  const details = root.querySelector("details");
  const summary = root.querySelector("summary");
  return { details, summary, button: root.querySelector("button") };
}

function mountHoldButton() {
  document.body.innerHTML =
    `<button type="button" data-action="busy-send" data-hold-action="busy-send">Send</button>`;
  const button = document.body.querySelector("button");
  const holds = [];
  document.addEventListener("hold-action", (event) => holds.push(event.detail?.action));
  return { button, holds };
}

function fire(el, type, props = {}) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, props);
  el.dispatchEvent(event);
  return event;
}

describe("press-hold disclosure", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    wirePressHold();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("a short click stays a click — no open, nothing suppressed", () => {
    const { details } = mount();
    fire(document.body.querySelector("summary"), "pointerdown", { clientX: 10, clientY: 10 });
    fire(document.body.querySelector("summary"), "pointerup");
    vi.advanceTimersByTime(600);
    const click = fire(document.body.querySelector("summary"), "click");
    expect(details.open).toBe(false);
    expect(click.defaultPrevented).toBe(false);
  });

  it("holding opens the menu and swallows the release click", () => {
    const { details, summary } = mount();
    fire(summary, "pointerdown", { clientX: 10, clientY: 10 });
    vi.advanceTimersByTime(500);
    expect(details.open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    const click = fire(summary, "click");
    expect(click.defaultPrevented).toBe(true);
    // The menu survived its own release click.
    expect(details.open).toBe(true);
  });

  it("a drag past the slop radius cancels the hold", () => {
    const { details, summary } = mount();
    fire(summary, "pointerdown", { clientX: 10, clientY: 10 });
    fire(summary, "pointermove", { clientX: 80, clientY: 10 });
    vi.advanceTimersByTime(500);
    expect(details.open).toBe(false);
  });

  it("right-click opens the menu and cancels its default", () => {
    const { details, summary } = mount();
    const menu = fire(summary, "contextmenu");
    expect(menu.defaultPrevented).toBe(true);
    expect(details.open).toBe(true);
    // The click that follows the right-click is spent on the swallow, so the
    // menu it just opened is not re-closed by it.
    expect(fire(summary, "click").defaultPrevented).toBe(true);
    expect(details.open).toBe(true);
  });

  it("ArrowDown opens the menu and focuses its first control", () => {
    const { details, summary, button } = mount();
    fire(summary, "keydown", { key: "ArrowDown" });
    expect(details.open).toBe(true);
    expect(document.activeElement).toBe(button);
  });

  it("toggle events keep aria-expanded honest", () => {
    const { details, summary } = mount();
    details.open = true;
    fire(details, "toggle");
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    details.open = false;
    fire(details, "toggle");
    expect(summary.getAttribute("aria-expanded")).toBe("false");
  });
});

describe("press-hold on a data-hold-action button", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    wirePressHold();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("a short click stays a click — no hold action, nothing suppressed", () => {
    const { button, holds } = mountHoldButton();
    fire(button, "pointerdown", { clientX: 10, clientY: 10 });
    fire(button, "pointerup");
    vi.advanceTimersByTime(600);
    expect(holds).toEqual([]);
    expect(fire(button, "click").defaultPrevented).toBe(false);
  });

  it("holding announces the named action once and swallows the release click", () => {
    const { button, holds } = mountHoldButton();
    fire(button, "pointerdown", { clientX: 10, clientY: 10 });
    vi.advanceTimersByTime(500);
    expect(holds).toEqual(["busy-send"]);
    // The release click is spent on the swallow, so a hold is ONE action — and
    // the flag is spent with it, leaving the next click a click.
    expect(fire(button, "click").defaultPrevented).toBe(true);
    expect(fire(button, "click").defaultPrevented).toBe(false);
  });

  it("a drag past the slop radius cancels the hold", () => {
    const { button, holds } = mountHoldButton();
    fire(button, "pointerdown", { clientX: 10, clientY: 10 });
    fire(button, "pointermove", { clientX: 80, clientY: 10 });
    vi.advanceTimersByTime(500);
    expect(holds).toEqual([]);
  });

  it("a non-primary mouse press is the platform menu's, not a hold", () => {
    const { button, holds } = mountHoldButton();
    fire(button, "pointerdown", { clientX: 10, clientY: 10, pointerType: "mouse", button: 2 });
    vi.advanceTimersByTime(600);
    expect(holds).toEqual([]);
  });
});
