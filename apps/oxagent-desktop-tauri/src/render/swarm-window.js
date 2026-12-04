// The floating swarm-activity window: the expanded live view (wave grid,
// child cards, wave channel) rendered through the shared float-window chrome
// at <body> level so it can never be clipped by the chat workspace and never
// pushes the composer out of view (§6 UI-1). The compact banner in the
// workspace keeps the summary; this window carries the depth.
//
// The wave channel feed inside is scroll-bounded with transcript-style bottom
// pinning (§6 UI-2): appended notes follow the reading position only while
// the operator is already near the bottom — scrolling up releases the pin so
// a long feed can be read in place.

import { state } from "../state/core.js";
import { esc } from "../state.js";
import { swarmForSession } from "../state/swarm.js";
import { chatSubagentsFor } from "../state/chat-subagents.js";
import { floatWindowChrome } from "./float-window.js";
import { boardBlock, planningRow, wavesBlock } from "./swarm.js";

/// The delegation window: EVERY child this thread delegated to, whatever
/// spawned it. A launched swarm run contributes its goal, wave grid, and wave
/// channel; a chat run's `grug_agent` subagents contribute the same wave grid
/// (a chat run binds no board, so there is nothing to say there). One window,
/// one geometry slot, one open/close contract — the body picks whichever
/// source this thread has.
///
/// The state slot keeps its historical id (`swarm`): it is the key the
/// operator's saved arrangement already lives under, and the visible title
/// carries the meaning.
///
/// The wave channel feed inside is scroll-bounded with transcript-style bottom
/// pinning (§6 UI-2): appended notes follow the reading position only while
/// the operator is already near the bottom — scrolling up releases the pin so
/// a long feed can be read in place.
export function swarmActivityWindow() {
  return floatWindowChrome({
    id: "swarm",
    title: "Delegations",
    body: () => swarmWindowBody(),
    label: "Delegations — child agents, waves, and the wave channel",
  });
}

export function swarmWindowBody() {
  const s = swarmForSession();
  const mirror = chatSubagentsFor(state.selectedSessionId);
  const swarmIds = new Set(Object.values(s?.waves || {}).flatMap((wave) =>
    wave.children.map((child) => child.childSessionId)));
  const workerWaves = Object.fromEntries(Object.entries(mirror?.waves || {}).map(([key, wave]) => [
    key, { ...wave, children: wave.children.filter((child) => !swarmIds.has(child.childSessionId)) },
  ]).filter(([, wave]) => wave.children.length));
  const sections = [];
  if (s) {
    const active = s.status === "launching" || s.status === "running";
    const hasWaves = Object.keys(s.waves || {}).length > 0;
    const goal = esc(s.goal || "");
    sections.push(`<section aria-label="Swarm launch">
      <div class="swarm-window-goal" title="${goal}">${goal}</div>
      ${hasWaves ? wavesBlock(s) : active ? planningRow(s) : ""}${boardBlock(s)}
    </section>`);
  }
  if (Object.keys(workerWaves).length) {
    sections.push(`<section aria-label="Delegated workers"><div class="swarm-window-goal">Delegated workers</div>${wavesBlock({ ...mirror, waves: workerWaves }, { workerList: true })}</section>`);
  }
  const load = state.delegationLoads?.[state.selectedSessionId];
  if (load === "loading" && !sections.length) return '<p class="swarm-window-empty" role="status">Loading delegated workers…</p>';
  if (load === "error") sections.push(`<p class="swarm-window-empty" role="status">Couldn’t load saved workers. <button type="button" class="link" data-action="retry-delegations">Retry</button></p>`);
  return sections.join("") || '<p class="swarm-window-empty">No delegated workers for this thread.</p>';
}

/* ─── Wave-channel bottom pinning (transcript parity) ─── */

// The board feed sticks to the newest note by default; the operator scrolling
// up releases the pin, scrolling back re-arms it. Mirrors the transcript's
// transcriptPin mechanism (render/chat.js) — scroll events don't bubble, so a
// document-level capture listener observes every `.swarm-board` scroll
// without per-render wiring and survives morphdom rebuilding the node.
export const boardPin = { enabled: true };

const BOARD_NEAR_BOTTOM_PX = 120;

function boardIsNearBottom(el) {
  return el.scrollHeight - el.scrollTop - el.clientHeight < BOARD_NEAR_BOTTOM_PX;
}

/// Re-evaluate the pin from a scroll of a board feed. Exported for tests.
export function handleSwarmBoardScroll(el) {
  boardPin.enabled = boardIsNearBottom(el);
}

/// Stick every rendered board feed to the bottom while pinned. Called after
/// each float-host render.
export function autoscrollSwarmBoard() {
  const el = document.querySelector("#floatWindow-swarm .swarm-board");
  if (el && boardPin.enabled) el.scrollTop = el.scrollHeight;
}

document.addEventListener("scroll", (event) => {
  const target = event.target;
  if (target instanceof Element && target.classList.contains("swarm-board")) {
    handleSwarmBoardScroll(target);
  }
}, true);
