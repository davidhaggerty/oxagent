// The always-visible window footer: OxAgent mark + version, workspace path, a
// live gateway connection chip, and a compact fleet-health chip.

import { state, esc, agents, agentUsable, selectedSession, footer } from "../state.js";
import { themeMark, patch } from "./_internal.js";

// Connected ⇔ !state.error && state.info; reuses the existing error channel
// rather than a dedicated health endpoint. The error message is surfaced as
// the Disconnected chip's tooltip.
export function renderFooter() {
  if (!footer) return;
  const version = state.info?.version ? `v${esc(state.info.version)}` : "";
  // The build id rides the tooltip, not the chip text (skew triage aid
  // without cluttering the footer): "v0.4.0" can be weeks of commits.
  const versionTitle = `OxAgent ${version} · build ${esc(String(state.info?.build || "dev"))}`;
  // The workspace line answers "where will my files land" — that is the
  // selected thread's project root, not the gateway's config default. A user
  // who opens a project thread must not read `.workspaces` here and think
  // their app ended up somewhere else. Falls back to the
  // config default when nothing is selected.
  const workspace =
    String(selectedSession()?.project_root || "").trim() || state.info?.workspace || "";
  const connected = !state.error && !!state.info;
  const connChip = connected
    // The Disconnected chip explains itself (#537) — the Connected chip gets
    // the pair's parity: a hover title naming the state.
    ? `<span class="conn-chip ok" title="Connected — gateway reachable"><span class="dot"></span>Connected</span>`
    // The Disconnected chip is a button: the error rides in the title and a
    // click re-polls the gateway on demand instead of waiting for the
    // poll interval.
    : `<button type="button" class="conn-chip bad" data-action="recheck-connection" title="${esc(state.error || "Gateway unreachable")} — click to recheck" aria-label="Disconnected — click to recheck"><span class="dot"></span>Disconnected · Recheck</button>`;
  // Compact fleet health: healthy/total agents. Clickable → Providers modal,
  // which is where fleet detail lives now that the Operations panel is gone.
  // Hidden until fleet metadata has loaded.
  const allAgents = agents();
  const healthyCount = allAgents.filter(agentUsable).length;
  // State class mirrors the conn-chip: ok (all healthy) / warn (some down) /
  // bad (all down) — the dot + ink shift so an unhealthy fleet reads at a
  // glance, not just in the digits.
  const fleetState = healthyCount === allAgents.length ? "ok" : healthyCount === 0 ? "bad" : "warn";
  // The visible text is a bare "2/3" ratio; title (hover) + aria-label (screen
  // reader) state the meaning: healthy/total, click → Providers.
  const fleetStatus = `${healthyCount}/${allAgents.length} agents healthy — manage providers`;
  const fleetChip = allAgents.length
    ? `<button type="button" class="fleet-chip ${fleetState}" data-action="providers" title="${fleetStatus}" aria-label="${fleetStatus}"><span class="dot"></span>${healthyCount}/${allAgents.length}</button>`
    : "";
  patch(footer, `
    <span class="brand">
      <span class="oxagent-mark">${themeMark()}</span>
      <span class="version" title="${versionTitle}">${version}</span>
    </span>
    ${workspace ? `<span class="footer-divider"></span><span class="footer-workspace" title="${esc(workspace)}">${esc(workspace)}</span>` : ""}
    <span class="footer-spacer"></span>
    ${fleetChip}
    ${connChip}`);
}
