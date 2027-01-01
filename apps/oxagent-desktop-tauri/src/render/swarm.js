// Grug Swarm render surface: the composer's Agents pill, the swarm launch
// bar, the Workers screen, and the live wave-progress banner that sits above
// the chat transcript.
//
// This module renders from `state.swarm` (populated by state/swarm.js) and
// the per-session `state.agentsMode` map. It owns no state — every function
// is a pure HTML-string builder over the live state singleton, diffed into
// the DOM by morphdom in renderChat (so live wave updates patch the cards in
// place without losing focus or scroll).
//
// Visual contract: the banner uses the .swarm-banner chrome (positioning,
// padding) with the .thinking-dots / .spinner primitives for live states, so
// swarm progress reads as a first-class OxAgent surface, not a pasted-on
// widget. Specialist names use the mono .message-model style; child statuses
// map to the same good/bad/live color bands the rest of the app uses.

import { chatSubagentsFor, childPhaseIsLive, CHILD_PHASE_LABELS } from "../state/chat-subagents.js";
import { isGoneError } from "../state/fetch-failure.js";
import {
  state,
  esc,
  isUuid,
  getAgentsMode,
  getSwarmLaunchArmed,
  isSwarmActive,
  swarmForSession,
  providers,
  effectiveAgentId,
  swarmWorkerCount,
  swarmWorkerRoster,
  swarmWorkerReasoningFor,
  swarmApprovalPolicy,
  swarmChildSandbox,
  swarmApplyPolicy,
  approvalPolicyDescription,
  getPlanMode,
  grugRosterMirror,
  grugSurface,
  getFullAccess,
} from "../state.js";
import { humanDuration, formatTokens, truncateText as truncate, profileLabel, modelDetail } from "../state.js";
import { renderMarkdown } from "../lib/markdown.js";
import { icon } from "../lib/icons.js";
import { simpleModal, approvalArgumentsDetails, detailsOpenAttr, brainToggle, patch, invalidatePatch } from "./_internal.js";
import { liveToolRow } from "./tool-row.js";

// Help copy for the child-sandbox dial. Full access is only launchable with
// approval mode YOLO — the gateway 400s the pair otherwise — so the copy says
// so before the operator burns a launch on a rejected request. The inherit
// branch names the unattended+confined trap: network commands hard-deny
// there, so children doing web research need the sandbox raised (or the
// read-only web tools, which fetch in-process).
export function childSandboxDescription(childSandbox, approvalPolicy) {
  if (childSandbox === "full-access") {
    const suffix = approvalPolicy === "unattended"
      ? " Children run directly on the host — no sandbox, no per-action approvals. Applies to this session's swarm launches."
      : " Requires approval mode YOLO — the gateway rejects the launch otherwise.";
    return suffix;
  }
  if (approvalPolicy === "unattended") {
    return "Children run inside the gateway's sandbox; network commands hard-deny there, so web research goes through the web_search/web_fetch tools (in-process, no approval). Raise to Full access if children must reach the network from the shell.";
  }
  return "Children run inside the sandbox configured for the gateway (default: workspace-scoped).";
}

// Help copy for the apply-policy dial.
export function applyPolicyDescription(applyPolicy) {
  if (applyPolicy === "manual") {
    return "swarm_apply is disabled for the run — children report artifacts and you integrate them by hand.";
  }
  if (applyPolicy === "pr") {
    return "Each child's captured work is published automatically as its own GitHub pull request (branch oxagent-swarm/…) — review and merge at the PR. Requires the gh CLI.";
  }
  return "The Big Brain integrates children's work itself via swarm_apply (approval policy still gates each apply).";
}

/* ─── Composer Agents pill + hint ─── */

/// A profile as one line of swarm copy: its label, plus the model when that
/// says something the label doesn't (an unnamed profile is labeled by its
/// model, so appending it again would print the same string twice).
function brainLabel(provider) {
  const name = profileLabel(provider) || provider?.agent_id || "—";
  const model = modelDetail(provider) || (provider?.model ? "" : "model not set");
  return model ? `${name} · ${model}` : name;
}

const TOOLTIP_PLAN = "Plan mode — the agent investigates read-only and presents a plan for your approval before making any changes. Orthogonal to who helps this thread: it layers on whatever Agents state is active.";

// The Grug pill's two states — the one delegation control. Both are ordinary
// chat: Off keeps the delegation family off the wire, On puts it on the wire
// and lets the model decide whether the task needs zero, one, or several
// workers. Neither state forces a worker, a planning turn, or a git setup, and
// neither routes Send anywhere but the normal chat path — a deliberate swarm
// launch is the popover's "Run as Swarm…" quick action.
const AGENTS_MODES = [
  { value: "off", label: "Grug swarm off", desc: "Normal chat — just the picked model, no delegation." },
  { value: "on", label: "Grug swarm on", desc: "Normal chat with delegation available — the model decides whether a task needs zero, one, or several workers." },
];

export function agentsLabelFor(mode) {
  return AGENTS_MODES.find((entry) => entry.value === mode)?.label || "Grug swarm off";
}

/// One subagent-model row: the profile's label with its model as a muted
/// detail on the SAME line (the popover exists to disambiguate profiles, so a
/// row that ellipsizes its own name is useless). Every clamped string carries
/// its own hover title, and the checkbox's aria-label says what checking it
/// does in the operator's own vocabulary — pin / unpin, the words the heading
/// and the chips use, so the control never has to be guessed at.
/// A pinned row leads with the drag grip: the pins ARE the rotation order the
/// server walks, so their order is a setting, not decoration.
function subagentModelRow(provider, { picked }) {
  const agentId = provider.agent_id;
  if (!agentId) return "";
  const label = profileLabel(provider) || agentId;
  const model = modelDetail(provider);
  const detail = model ? `<span class="composer-menu-model" title="${esc(model)}">${esc(model)}</span>` : "";
  const grip = picked
    ? `<button type="button" class="subagent-grip" data-subagent-drag data-value="${esc(agentId)}" aria-label="Reorder ${esc(label)} — drag it, or press the up and down arrow keys" title="Drag to reorder — subagents are handed work in this order">${icon("drag")}</button>`
    : `<span class="subagent-grip subagent-grip--empty" aria-hidden="true"></span>`;
  // The pin state is stated, not implied by a checked box: a pinned row wears
  // the word, an available row says what checking it does.
  const pinChip = picked
    ? `<span class="subagent-pin-chip" aria-hidden="true">pinned</span>`
    : "";
  return `<div class="subagent-row${picked ? " is-picked" : ""}" data-subagent-row data-value="${esc(agentId)}">
          ${grip}
          <label class="composer-menu-item composer-menu-checkrow" title="${esc(label)}${model ? ` — ${esc(model)}` : ""}">
            <input type="checkbox" data-action="toggle-subagent-model" data-value="${esc(agentId)}" ${picked ? "checked" : ""} aria-label="${esc(picked ? `Unpin ${label} from this thread` : `Pin ${label} to this thread`)}">
            <span class="subagent-copy">
              <span class="composer-menu-name" title="${esc(label)}">${esc(label)}</span>
              ${detail}
            </span>
            ${pinChip}
          </label>
        </div>`;
}

/// The Grug pill — may this thread delegate? One footer control, two states,
/// the model picker owning model choice (including one-shot Auto). The
/// summary is icon-only at Off (the calm default; the aria-label carries the
/// state) and shows the label when On. The popover carries the roster (who
/// can receive work) up front, the worker tuning and permission controls
/// behind an Advanced section, and the deliberate launch as a "Run as
/// Swarm…" quick action — launch-specific options live there, not in the
/// composer.
export function agentsPill(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  const mode = getAgentsMode(id);
  const label = agentsLabelFor(mode);
  const pinned = grugSurface(id) !== "auto" || state.agentsMode?.[id];
  const readiness = grugReadinessLine();
  const items = AGENTS_MODES.map((entry) => `
        <button type="button" class="composer-menu-item${entry.value === mode ? " is-selected" : ""}" data-action="set-agents-mode" data-value="${entry.value}" role="menuitemradio" aria-checked="${entry.value === mode}" title="${esc(entry.desc)}">
          <span class="composer-menu-name">${esc(entry.label)}</span>
          <span class="composer-menu-desc">${esc(entry.desc)}</span>
          ${entry.value === mode ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
        </button>`).join("");
  // Subagent models: the composer's roster picker. Any configured profile is
  // pickable — an explicit session pick outranks the role taxonomy — and the
  // checked set IS the effective roster the server rotates and admits.
  // Archived profiles never render: a retired upstream is not a worker (the
  // server's fleet ids and the runtime roster both drop them too).
  const pickable = providers().filter((provider) => provider.agent_id && !provider.archived);
  const knownIds = new Set(pickable.map((provider) => provider.agent_id));
  const serverPicks = (grugRosterMirror(id)?.roster?.workers || []).filter((workerId) =>
    knownIds.has(workerId),
  );
  const effective = serverPicks.length ? serverPicks : swarmWorkerRoster(id);
  const picked = new Set(effective);
  // Roster order is rotation order: the picks render FIRST, in the order the
  // server will hand them work — the drag grip reorders exactly that list.
  // The rest follow alphabetically so the tail stops reshuffling as picks come
  // and go, and a heading separates "armed" from "available".
  const providersById = new Map(pickable.map((provider) => [provider.agent_id, provider]));
  const pickedRows = [...picked]
    .map((agentId) => providersById.get(agentId))
    .filter(Boolean)
    .map((provider) => subagentModelRow(provider, { picked: true }));
  const availableRows = pickable
    .filter((provider) => !picked.has(provider.agent_id))
    .sort((left, right) => profileLabel(left).localeCompare(profileLabel(right)))
    .map((provider) => subagentModelRow(provider, { picked: false }));
  const modelRows = pickedRows.join("")
    + (availableRows.length
      ? `<p class="composer-menu-heading composer-menu-heading--sub">Available — pin to add</p>${availableRows.join("")}`
      : "");
  // The roster is a session-scoped PIN list, and the popover says so: the
  // pinned group is what the server rotates; the tail is what could be pinned.
  // A thread with no list of its own follows the configured defaults, so the
  // heading names that instead of pretending the defaults are local pins —
  // and "Reset to defaults" exists only once there is something to reset.
  const sortHint = pickedRows.length > 1
    ? `<span class="composer-menu-hint">drag to sort</span>`
    : "";
  const rosterHeading = serverPicks.length
    ? `Pinned to this thread${sortHint}`
    : `Default workers — pin to make this thread's own list${sortHint}`;
  const resetRosterRow = serverPicks.length
    ? `<button type="button" class="composer-menu-item composer-menu-reset" data-action="reset-subagent-roster" role="menuitem" title="Clear this thread's pins and follow the configured defaults again">Reset to defaults</button>`
    : "";
  // Off renders no label span: the default state keeps the footer an icon row
  // (the one-row-footer rule); On names itself so the granted permission is
  // visible without opening the popover.
  const summaryLabel = mode === "off" ? "" : ` <span class="perm-pill-label">${esc(label)}</span>`;
  const launchArmed = getSwarmLaunchArmed(id);
  return `<details class="composer-menu agents-pill${mode === "off" ? " agents-pill--solo" : ""}" ${detailsOpenAttr("agents-pill")}>
    <summary role="button" aria-label="Grug swarm: ${esc(label)}" title="Grug swarm: ${esc(label)} — ${esc(readiness)}">${icon("swarm")}${summaryLabel}${icon("chevron-down")}</summary>
    <div class="composer-menu-popover" role="menu" aria-label="Grug swarm — delegation for this thread">
      <div class="composer-menu-list">${items}</div>
      ${pinned ? '<button type="button" class="composer-menu-item composer-menu-reset" data-action="reset-grug-mode" role="menuitem">Use Settings default</button>' : ""}
      <button type="button" class="composer-menu-item" data-action="toggle-delegation-window" role="menuitem">${state.floatWindows.swarm.open ? "Hide delegations" : "Show delegations"}</button>
      <div class="composer-menu-separator" role="separator"></div>
      <p class="composer-menu-heading">${rosterHeading}</p>
      <div class="composer-menu-list composer-menu-list--models">${modelRows}</div>
      ${resetRosterRow}
      <div class="composer-menu-separator" role="separator"></div>
      <p class="composer-menu-heading composer-menu-heading--sub">Advanced</p>
      <p class="subagents-readiness">${esc(readiness)}</p>
      <button type="button" class="composer-menu-item" data-action="swarm-settings" role="menuitem">Workers &amp; permissions…</button>
      <div class="composer-menu-separator" role="separator"></div>
      <button type="button" class="composer-menu-item${launchArmed ? " is-selected" : ""}" data-action="arm-swarm-launch" role="menuitem" title="Launch a deliberate swarm for one goal — the picked model plans, worker children execute on isolated worktrees. Launch options open with the goal box.">
        <span class="composer-menu-name">Run as Swarm…</span>
        <span class="composer-menu-desc">One deliberate goal launch. Ordinary Send stays a normal chat.</span>
      </button>
    </div>
  </details>`;
}

/// Plan-mode toggle pill, ARMED-ONLY: the idle entry is the `/plan` slash
/// command (the footer carries no Plan button), and while plan mode is active
/// the amber pill is how the operator sees — and steps out of — the read-only
/// posture. Orthogonal to the Agents control — it's a capability restriction
/// (read-only until the plan is approved) that layers on whichever Agents
/// state is active, not a fourth state. The approval itself surfaces through
/// the existing OxLoop approval floater.
export function planModeToggle(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  const active = getPlanMode(id);
  if (!active) return "";
  return `<button type="button" class="composer-mode-option plan-mode-toggle is-active" data-action="toggle-plan-mode" aria-pressed="true" title="${TOOLTIP_PLAN} — or use /plan">Plan</button>`;
}

export function grugReadinessLine() {
  // The effective roster mirrors the server cascade: the session's composer
  // picks, else the marked smalls, else every configured profile (a
  // single-model setup self-delegates in a fresh context). Archived
  // profiles are not workers — they never count.
  const pickable = providers().filter((provider) => provider.agent_id && !provider.archived);
  const knownIds = new Set(pickable.map((provider) => provider.agent_id));
  const picks = (grugRosterMirror()?.roster?.workers || []).filter((workerId) =>
    knownIds.has(workerId),
  );
  if (picks.length) return `${picks.length} picked subagent model${picks.length === 1 ? "" : "s"}`;
  const smalls = pickable.filter((provider) => provider.role === "small");
  if (smalls.length) return `${smalls.length} worker${smalls.length === 1 ? "" : "s"} ready`;
  const all = [...knownIds];
  if (!all.length) return "No models configured — add a provider first.";
  return `${all.length} model${all.length === 1 ? "" : "s"} ready (self-delegation)`;
}

export function swarmReadiness() {
  const configured = providers().filter((provider) => provider.agent_id && !provider.archived);
  // The planner is whatever profile will run this thread: the session pin,
  // else the gateway's default-chain resolution. Any live profile can lead —
  // the role mark is a preference hint, not a gate.
  const planner = configured.find((provider) => provider.agent_id === effectiveAgentId())
    || configured.find((provider) => provider.is_default)
    || configured[0]
    || null;
  // Every live profile is eligible to receive delegated work; the Small mark
  // seeds the default crew. One model is enough (self-delegation in a fresh
  // context).
  const workersReady = configured.length >= 1;
  // `0` is the Providers screen's "no turn limit" (render/providers.js), not a
  // zero-token budget: counting it as insufficient disabled Save/launch for
  // every profile that runs unbounded.
  const plannerCap = Number(planner?.max_iterations ?? 0);
  const iterationsReady = Boolean(planner) && (plannerCap === 0 || plannerCap >= 2);

  // Worktree isolation branches from the workspace's git HEAD — a workspace
  // confirmed to lack a repository blocks swarm (the git-bootstrap route is
  // the fix). Unknown (no probe yet) counts as ready; the hint appears only
  // once the arming probe has confirmed the gap.
  const gitReady = !(state.workspaceGit?.sessionId === state.selectedSessionId && state.workspaceGit.isRepo === false);
  return {
    ready: workersReady && iterationsReady && gitReady,
    workersReady,
    iterationsReady,
    gitReady,
    planner,
    workers: configured,
  };
}

/* ─── Swarm Settings modal ─── */

/// The per-worker thinking select rendered beside each worker checkbox row.
/// Options follow the profile's resolved control shape (the same shapes the
/// composer's thinking picker honors): effort-style profiles get the level
/// list (Minimal under an Advanced optgroup), toggle/model_pair collapse to
/// Off/On ("On" carries the wire value "medium"), and a "none" profile hides
/// the select entirely — nothing is ever emitted to a provider that can't
/// think. The empty value means "Profile default": no `worker_reasoning` key
/// is sent for that worker.
function workerThinkingSelect(provider, current) {
  const shape = provider.thinking_control || "none";
  if (shape === "none") return "";
  const name = provider.display_name || provider.agent_id;
  const option = (value, label) => `<option value="${value}"${current === value ? " selected" : ""}>${esc(label)}</option>`;
  // The profile's wire-accepted levels straight from the provider-config
  // payload — the same list the composer's picker renders — falling back to
  // the runtime's six storage levels when the payload predates the field.
  const levelNames = { off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", max: "Max" };
  const levelList = Array.isArray(provider.thinking_levels) && provider.thinking_levels.length
    ? provider.thinking_levels
    : ["off", "minimal", "low", "medium", "high", "max"];
  const levels = option("", "Profile default")
    + levelList
      .filter((value) => value !== "minimal")
      .map((value) => option(value, levelNames[value] || value))
      .join("");
  const html = shape === "toggle" || shape === "model_pair"
    ? option("", "Profile default") + option("off", "Off") + option("medium", "On")
    : levels
      + (levelList.includes("minimal")
        ? `<optgroup label="Advanced">${option("minimal", "Minimal")}</optgroup>`
        : "");
  return `<select class="swarm-worker-thinking" data-action="swarm-worker-thinking" data-worker="${esc(provider.agent_id)}" aria-label="Thinking level for ${esc(name)}" title="Per-worker thinking level — sent with the launch as worker_reasoning">${html}</select>`;
}

/// The Crews fieldset: saved launch configs as loadable chips (with per-chip
/// delete) plus the save row. Crews are global (gateway-backed), so the list
/// renders from the cached `state.swarmCrews`; a fetch failure says so instead
/// of pretending there are none.
function crewsFieldset() {
  const crews = Array.isArray(state.swarmCrews) ? state.swarmCrews : null;
  const error = state.swarmCrewsError
    ? `<p class="auto-help">Couldn't load Crews: ${esc(state.swarmCrewsError)}</p>`
    : "";
  const chips = crews && crews.length
    ? `<div class="crew-chip-row">${crews.map((crew) => {
        const workers = (crew.payload?.workers || []).length;
        const meta = `${workers} worker${workers === 1 ? "" : "s"}${crew.payload?.child_sandbox === "full-access" ? " · full-access" : ""}`;
        return `<span class="crew-chip">
          <button type="button" class="crew-chip-load" data-action="crew-load" data-crew-id="${esc(crew.id)}" title="Load this Crew's settings into the form below">
            <span class="crew-chip-name" title="${esc(crew.name)}">${esc(crew.name)}</span>
            <span class="crew-chip-meta">${esc(meta)}</span>
          </button>
          <button type="button" class="icon crew-chip-delete" data-action="crew-delete" data-crew-id="${esc(crew.id)}" aria-label="Delete Crew ${esc(crew.name)}" title="Delete Crew">×</button>
        </span>`;
      }).join("")}</div>`
    : crews
      ? `<p class="auto-help">No Crews saved yet — tune the sections below and save the combination.</p>`
      : `<p class="auto-help">Loading Crews…</p>`;
  return `<fieldset class="auto-fieldset">
    <legend>Crews</legend>
    <p class="auto-help">A Crew snapshots the worker roster, per-worker thinking, and launch dials. Click a chip to load it; saving under an existing name replaces it.</p>
    ${error}${chips}
    <div class="crew-save-row">
      <input type="text" name="crew_name" maxlength="120" placeholder="Name this Crew…" aria-label="Crew name">
      <button type="button" class="ghost" data-action="crew-save" title="Type a Crew name in the field, then save">Save current as Crew</button>
    </div>
  </fieldset>`;
}

// The Workers screen (gear menu / the Agents pill's "Configure workers…").
// The planner is this thread's picked model — the composer's model picker
// owns it, and any live profile can lead (when nothing is pinned the gateway
// resolves the configured default, then the first live profile). This panel
// configures the OTHER half of the delegation family: the checklist of worker
// profiles (checked workers receive delegated work — `grug_agent` subagent
// calls and swarm waves alike), each carrying the role toggle and per-worker
// thinking levels. The checkboxes drive the SERVER-side `oxagent.grug_roster`
// via PATCH (per-session; the launch request's `workers` stays as the
// one-off override). Crews and the launch dials stay here.
// The arguments this modal was last rendered with, so a drill-in can rebuild
// exactly the same view on the way back (the replayProviderModal contract).
let lastSwarmSettingsArgs = { back: "" };

/// Replay seam for the "Providers…" fix-links INSIDE the Workers modal.
/// Those links are recursive drill-ins: without a pushed layer, opening
/// Providers from here ended the flow, so the operator had to walk Settings →
/// Advanced → Swarm Settings again to finish configuring the roster they were
/// in. The re-render reads `providers()` and the swarm config as they stand —
/// the provider save path refreshes both — so no loader is re-run here.
export function replaySwarmSettingsModal() {
  const args = lastSwarmSettingsArgs;
  return () => swarmSettingsModal(args);
}

export function swarmSettingsModal({ back = "" } = {}) {
  lastSwarmSettingsArgs = { back };
  const id = state.selectedSessionId;
  const { workersReady, iterationsReady, gitReady, planner, workers } = swarmReadiness();
  const currentWorkers = swarmWorkerCount(id);
  const maxWorkers = state.swarmConfig?.max_workers || 64;
  // `[swarm] max_iterations`: empty means unset — the child follows the model's
  // own budget. A number is the operator's override for every child.
  const configuredCap = state.swarmConfig?.max_iterations ?? "";
  // `[swarm] max_waves`: total numbered waves a single run may fan out.
  const configuredWaves = state.swarmConfig?.max_waves ?? 64;
  const currentPolicy = swarmApprovalPolicy(id);
  const childSandbox = swarmChildSandbox(id);
  const applyPolicy = swarmApplyPolicy(id);
  const roster = swarmWorkerRoster(id);
  const policyOptions = [
    { value: "prompt", label: "Ask", desc: "File writes and commands require approval." },
    { value: "workspace", label: "Workspace", desc: "File writes are automatic; commands require approval." },
    { value: "unattended", label: "YOLO (worktree)", desc: "Files and authorized commands run automatically. Applying to your branch still requires confirmation." },
  ];

  // Readiness strip: the planner line first, then the blocking warnings with
  // their fix links. Any live profile can lead, so there is no worker-marked
  // nudge.
  const plannerLine = planner
    ? `Planner: ${esc(brainLabel(planner))} — the thread's picked model.`
    : `Planner: none configured — pick a model in the composer.`;
  const strip = !workersReady
    ? `<p class="auto-help roster-strip roster-strip--warn">Swarm needs at least one model profile to run workers. <button type="button" class="auto-roster-link" data-action="providers" data-return="swarm-settings">Configure providers…</button></p>`
    : !planner
      ? `<p class="auto-help roster-strip roster-strip--warn">Swarm needs a planner — pick a model in the composer. <button type="button" class="auto-roster-link" data-action="providers" data-return="swarm-settings">Configure providers…</button></p>`
      : !iterationsReady
        ? `<p class="auto-help roster-strip roster-strip--warn">The planner needs at least 2 iterations to delegate and integrate results (or 0 for no turn limit). <button type="button" class="auto-roster-link" data-action="providers" data-return="swarm-settings">Increase iterations</button></p>`
        : !gitReady
          ? `<p class="auto-help roster-strip roster-strip--warn">The workspace isn't a Git repository — swarm worktrees branch from git HEAD. <button type="button" class="auto-roster-link" data-action="git-bootstrap">Initialize Git…</button></p>`
          : `<p class="auto-help roster-strip roster-strip--ok">Ready — ${plannerLine} · ${workers.length} worker${workers.length === 1 ? "" : "s"}</p>`;

  // Why Save is disabled, spelled out on the button itself: the strip above
  // names the same blocker, but it scrolls out of view while the button does not.
  const blockedReason = workersReady && iterationsReady
    ? ""
    : !workersReady
      ? "Add at least one model profile in Providers first."
      : !iterationsReady
        ? "Raise the planner's Run length to 2 or more (or 0 for no turn limit)."
        : "Initialize Git in this workspace first.";

  // Workers stanza: the eligibility checklist. Checked state renders from the
  // EFFECTIVE roster (server-side `oxagent.grug_roster`, live-filtered to
  // profiles that still exist); thinking selects prefer the server levels
  // over the legacy localStorage map. The select sits OUTSIDE the checkbox
  // label so choosing a level can't toggle the row.
  const rosterSet = new Set(roster);
  const reasoningMap = {
    ...swarmWorkerReasoningFor(id),
    ...(grugRosterMirror(id)?.roster?.worker_reasoning || {}),
  };
  const overrideCount = Object.keys(reasoningMap).length;
  const workerRows = workers.length
    ? workers.map((provider) => `<div class="swarm-worker-row">
      <label class="swarm-worker-main">
        <input type="checkbox" name="swarm-worker" value="${esc(provider.agent_id)}" ${rosterSet.has(provider.agent_id) ? "checked" : ""} aria-label="Include ${esc(brainLabel(provider))} in delegated work">
        <span class="swarm-worker-name">${esc(profileLabel(provider) || provider.agent_id)}</span>
        <span class="swarm-worker-model">${esc(modelDetail(provider))}</span>
      </label>
      ${brainToggle(provider)}
      ${workerThinkingSelect(provider, reasoningMap[provider.agent_id])}
    </div>`).join("")
    : `<p class="auto-help">No model profiles yet. Add one in <button type="button" class="auto-roster-link" data-action="providers" data-return="swarm-settings">Providers…</button></p>`;
  const rosterSummary = workers.length
    ? `<p class="auto-help">${roster.length} of ${workers.length} eligible${overrideCount ? ` · ${overrideCount} thinking override${overrideCount === 1 ? "" : "s"}` : ""}</p>`
    : "";

  // Types stanza: Explore-class (read-only pin) vs General-class, each entry
  // `name — description`. Server-provided (built-ins + config definitions);
  // the workspace-boundary copy above is the operator-facing statement of
  // the isolation rule.
  const types = grugRosterMirror(id)?.types || [];
  const exploreClass = types.filter((entry) => entry.access === "read_only");
  const generalClass = types.filter((entry) => entry.access !== "read_only");
  const typeRow = (entry) =>
    `<div class="swarm-worker-row roster-type-row">
      <span class="swarm-worker-name">${esc(entry.name)}</span>
      <span class="swarm-worker-model">${esc(entry.description)}</span>
      <span class="roster-chip ${entry.access === "read_only" ? "roster-chip--read" : "roster-chip--write"}">${entry.access === "read_only" ? "read" : "write"}</span>
    </div>`;
  const typesStanza = types.length
    ? `${exploreClass.length ? `<p class="auto-help roster-class-head">Explore-class</p>${exploreClass.map(typeRow).join("")}` : ""}${generalClass.length ? `<p class="auto-help roster-class-head">General-class</p>${generalClass.map(typeRow).join("")}` : ""}`
    : `<p class="auto-help">No agent types defined — subagent calls address worker profiles directly.</p>`;
  const directWritesArmed = grugRosterMirror(id)?.roster?.direct_writes === true;
  // The children's tier follows the SESSION's own Full Access posture, and the
  // roster flag is the veto — so the box reflects the effective arm, not the
  // raw stored flag (that flag is unset on an armed session).
  const fullAccessChildrenVetoed =
    grugRosterMirror(id)?.roster?.full_access_children === false;
  const fullAccessArmed = getFullAccess(id) && !fullAccessChildrenVetoed;

  const policyOptionsHtml = policyOptions.map((opt) =>
    `<option value="${opt.value}" ${currentPolicy === opt.value ? "selected" : ""}>${esc(opt.label)}</option>`,
  ).join("");

  simpleModal(
    "Workers",
    `One delegation family: the planner is this thread's picked model (the composer's model picker) — any model can plan or work. Checked profiles receive delegated work — subagent calls and swarm waves alike. Writes stay isolated: read-only children see your real working tree, write children work in an isolated copy.`,
    `<form class="form-stack auto-settings" data-form="swarm-ceiling">
      <fieldset class="auto-fieldset">
        <legend>Gateway concurrency</legend>
        <label>Worker ceiling<input type="number" name="max_workers" min="${esc(state.swarmConfig?.default_workers ?? 3)}" max="2048" step="1" value="${esc(maxWorkers)}" required></label>
        <p class="auto-help">Default 64, maximum 2,048. Raising this limit does not start workers. Set Worker slots below for this thread. Large waves can increase costs, hit rate limits and exhaust local resources.</p>
        <button type="submit">Save worker ceiling</button>
      </fieldset>
    </form>
    <form class="form-stack auto-settings" data-form="swarm-child-clock">
      <fieldset class="auto-fieldset">
        <legend>Profile-wide child deadline</legend>
        <label>Child time limit (minutes)<input type="number" name="child_wall_clock_minutes" min="0.016666666666666666" max="525600" step="any" value="${esc((state.swarmConfig?.child_wall_clock_seconds ?? 3600) / 60)}"><span class="hint">Defaults to 60 minutes per execution attempt, independent of the parent watchdog.</span></label>
        <button type="submit">Save child time limit</button>
      </fieldset>
    </form>
    <form class="form-stack auto-settings" data-form="swarm-settings">
      ${strip}
      <fieldset class="auto-fieldset">
        <legend>Workers — receive delegated tasks</legend>
        <p class="auto-help">Checked profiles receive delegated tasks — subagent calls and swarm waves alike. Any live model can work; the Small mark seeds the default crew. Unchecking excludes a profile from delegation; it stays available for chat.</p>
        <p class="auto-help">Role is a preference hint: click a brain mark to switch a profile between Big (planner/Auto default) and Small (default worker) — it never blocks planning or working.</p>
        <div class="swarm-worker-list">${workerRows}</div>
        ${rosterSummary}
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Agent types</legend>
        <p class="auto-help">Explore-class agents read your real working tree (read-only); writes always happen in an isolated copy${directWritesArmed ? " — unless Direct edits is armed below" : ""}.</p>
        ${typesStanza}
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Privileged children</legend>
        <label class="swarm-worker-row">
          <input type="checkbox" data-action="toggle-grug-arm" data-value="direct_writes" ${directWritesArmed ? "checked" : ""} aria-label="Arm direct-edit subagents">
          <span class="swarm-worker-name">Direct edits</span>
        </label>
        <p class="auto-help">A <code>grug_agent</code> call with <code>worktree: false</code> may run ONE synchronous child directly on your real working tree (checkpoint-pinned; /undo reverts the whole edit set). Off = isolated worktrees only.</p>
        <label class="swarm-worker-row">
          <input type="checkbox" data-action="toggle-grug-arm" data-value="full_access_children" ${fullAccessArmed ? "checked" : ""} aria-label="Full-access subagents inherit this session's Full Access posture">
          <span class="swarm-worker-name">Full-access children</span>
        </label>
        <p class="auto-help">Subagents inherit this session's Full Access posture (network on, writes land immediately) — including a <code>grug_agent</code> call that omits <code>access</code>. It only bites when the session itself is Full Access (unattended + full-access sandbox), so the child never exceeds its parent; unchecking is the veto. Approvals and the land gate still apply.</p>
      </fieldset>
      ${crewsFieldset()}
      <fieldset class="auto-fieldset">
        <legend>Sibling communication</legend>
        <label class="swarm-worker-row">
          <input type="checkbox" name="child_channel" ${state.swarmConfig?.child_channel === false ? "" : "checked"} aria-label="Let children post to a shared wave channel">
          <span class="swarm-worker-name">Shared wave channel</span>
        </label>
        <p class="auto-help">Children can post short coordination notes (file claims, interface contracts) and read their siblings'. Off keeps every child strictly independent. Applies to new swarm launches.</p>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Child turn budget</legend>
        <label>Max iterations per child<input type="number" name="swarm_max_iterations" min="0" step="1" value="${esc(configuredCap)}" placeholder="the model's own"><span class="hint">Blank or 0 clears your override — each child then follows its worker profile's own budget (the model's max turns; 0 here is not unlimited). A number is your override and wins over both the profile and the session ceiling.</span></label>
        <p class="auto-help">Whatever it resolves to, the child is told its budget in its first message — so it plans to finish inside it instead of meeting the wall.</p>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Wave budget</legend>
        <label>Max waves per swarm run<input type="number" name="swarm_max_waves" min="1" step="1" value="${esc(configuredWaves)}"><span class="hint">Defaults to 64 waves per run. Worker slots limit concurrency within each wave. Also settable in config.toml as [swarm] max_waves.</span></label>
        <p class="auto-help">The planner is told this budget when the swarm launches. A wave past it is refused with a wrap-up directive instead of spawning.</p>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Launch</legend>
        <label>Worker slots (parallel children)<input type="number" name="worker_count" min="1" max="${maxWorkers}" step="1" value="${currentWorkers}" required></label>
        <p class="auto-help">How many children run at once — applies to swarm launches and delegated waves from this session. Bounded by the gateway worker ceiling.</p>
        <label>Approval mode<select name="approval_policy" data-action="swarm-approval-policy">${policyOptionsHtml}</select></label>
        <p class="auto-help">${esc(approvalPolicyDescription(currentPolicy))}</p>
        <label>Child sandbox<select name="child_sandbox" data-action="swarm-child-sandbox">
          <option value="" ${childSandbox === "" ? "selected" : ""}>Inherit configured sandbox</option>
          <option value="full-access" ${childSandbox === "full-access" ? "selected" : ""}>Full access (this session's children)</option>
        </select></label>
        <p class="auto-help">${esc(childSandboxDescription(childSandbox, currentPolicy))}</p>
        <label>Apply policy<select name="apply_policy" data-action="swarm-apply-policy">
          <option value="agent" ${applyPolicy === "agent" ? "selected" : ""}>Agent applies (swarm_apply)</option>
          <option value="manual" ${applyPolicy === "manual" ? "selected" : ""}>Manual — I apply by hand</option>
          <option value="pr" ${applyPolicy === "pr" ? "selected" : ""}>PR fan-out — one pull request per child</option>
        </select></label>
        <p class="auto-help">${esc(applyPolicyDescription(applyPolicy))}</p>
      </fieldset>
      <button class="primary" type="submit" ${workersReady && iterationsReady ? "" : `disabled title="${esc(blockedReason)}"`}>${workersReady && iterationsReady ? "Save" : "Configure workers to launch"}</button>
    </form>`,
    { back },
  );
}

/// A one-line explainer shown above the composer while the operator has armed
/// a deliberate swarm launch ("Run as Swarm…") and no run is active. The Grug
/// toggle alone never shows this bar.
export function swarmHint(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!getSwarmLaunchArmed(id) || isSwarmActive(id)) return "";
  const { ready, workersReady, iterationsReady, gitReady, planner, workers } = swarmReadiness();
  if (!workersReady) {
    return `<div class="swarm-hint swarm-hint--warning"><span>Swarm needs at least one model profile to run workers.</span><button type="button" data-action="swarm-settings">Configure workers</button></div>`;
  }
  if (!planner) {
    return `<div class="swarm-hint swarm-hint--warning"><span>Swarm needs a planner — pick a model in the composer.</span><button type="button" data-action="providers">Configure providers</button></div>`;
  }
  if (!iterationsReady) {
    return `<div class="swarm-hint swarm-hint--warning"><span>The planner needs at least 2 iterations to delegate and integrate results (or 0 for no turn limit).</span><button type="button" data-action="providers">Increase iterations</button></div>`;
  }
  // The workspace must be a Git repository: swarm branches child worktrees
  // from HEAD, so a plain folder blocks the launch (the gateway 404s the
  // launch and the in-band git-init thrashes the approval gate). Offer the
  // Same fix the CLI's `sessions git-bootstrap` provides.
  if (!gitReady) {
    return `<div class="swarm-hint swarm-hint--warning"><span>The workspace isn't a Git repository — Grug Swarm branches child worktrees from git HEAD. Initialize one to enable swarm.</span><button type="button" data-action="git-bootstrap">Initialize Git…</button></div>`;
  }
  if (!ready) return "";
  const roster = swarmWorkerRoster(id);
  const rosterNote = roster.length !== workers.length
    ? `${roster.length} of ${workers.length} profiles`
    : `${workers.length} ${workers.length === 1 ? "profile" : "profiles"}`;
  const currentPolicy = swarmApprovalPolicy(id);
  const currentWorkers = swarmWorkerCount(id);
  const childSandbox = swarmChildSandbox(id);
  const applyPolicy = swarmApplyPolicy(id);
  const modeLabel = { prompt: "Ask", workspace: "Workspace", unattended: "YOLO" }[currentPolicy] || currentPolicy;
  // The composer doubles as the goal box in swarm mode, so the launch-bar
  // status line must track the draft: instructing "Enter a goal above to
  // launch." beside a button that already reads "Launch swarm" is a stale
  // instruction at the exact moment of launching (the #482 honest-state
  // Family). Swarm launches are goal-mandatory — attachments
  // don't substitute — so the draft alone is the signal.
  const goalSet = (state.drafts?.[id] || "").trim() !== "";
  // Compact Crew picker: saved launch configs, applied in one change (with a
  // toast naming the Crew). The placeholder option doubles as the label and
  // shows the last-loaded Crew's name; picking a Crew resets the select so the
  // same choice can be re-applied after manual tweaks.
  const crews = Array.isArray(state.swarmCrews) ? state.swarmCrews : [];
  const loadedCrew = state.swarmLoadedCrew?.[id];
  const crewPicker = crews.length
    ? `<select class="swarm-crew-picker" data-action="crew-picker" aria-label="Load a saved Crew" title="Saved Crews — picking one applies its roster, per-worker thinking, and launch dials">
        <option value="">${loadedCrew ? `Crew: ${loadedCrew}` : "Crews…"}</option>
        ${crews.map((crew) => `<option value="${esc(crew.id)}">${esc(crew.name)}</option>`).join("")}
      </select>`
    : "";
  // The launch bar is a status line, not a control panel: the planner (this
  // thread's picked model, or the gateway's fallback), the worker summary,
  // and the armed knobs render as text, and every knob is edited behind
  // "Configure workers…" (workers, roster, approval mode).
  return `<div class="swarm-hint swarm-hint--ready swarm-launch-bar">
    <div class="swarm-launch-bar-row">
      <span class="swarm-launch-bar-brains">
        <span><strong>Swarm ready</strong> — ${esc(brainLabel(planner))} plans · ${esc(rosterNote)} run the work · ${currentWorkers} workers · ${esc(modeLabel)} mode${applyPolicy === "manual" ? " · apply=manual" : ""}.</span>
      </span>
      <div class="swarm-launch-bar-controls">
        ${crewPicker}
        <button type="button" data-action="swarm-settings">Launch options…</button>
        <button type="button" data-action="disarm-swarm-launch" title="Cancel this launch — Send goes back to a normal chat">Cancel</button>
      </div>
    </div>
    ${planner ? "" : `<span class="swarm-hint swarm-hint--warning">No planner resolved — pick a model in the composer.</span>`}
    <span class="swarm-mode-desc">${esc(approvalPolicyDescription(currentPolicy))}</span>
    ${childSandbox === "full-access" ? `<span class="swarm-hint swarm-hint--danger">FULL ACCESS CHILDREN — this session's swarm launches run every child directly on the host: no sandbox, no per-action approvals. <button type="button" data-action="swarm-settings">Review</button></span>` : ""}
    <span class="swarm-hint-next">${goalSet ? "Goal set — press Launch swarm." : "Enter a goal above to launch."}</span>
  </div>`;
}

/// A dismissible empty-state nudge for the chat transcript. Shows only when
/// the active session has no messages, Grug is off, no launch is armed, and
/// the user hasn't dismissed it. Calls out delegation as an option for big
/// tasks so the feature is discoverable before the user ever turns it on.
/// Dismissed state persists in localStorage.
export function swarmEmptyNudge() {
  if (state.centerTab !== "chat") return "";
  if (state.history?.length) return "";
  if (getAgentsMode(state.selectedSessionId) === "on") return "";
  if (getSwarmLaunchArmed(state.selectedSessionId)) return "";
  if (isSwarmActive(state.selectedSessionId)) return "";
  // The Grug pill returns "" with no session selected, so advertising
  // delegation before a thread exists is a dead affordance. Gate on a session.
  if (!state.selectedSessionId) return "";
  if (localStorage.getItem("oxagent.swarmNudgeDismissed") === "true") return "";
  return `<div class="swarm-nudge">
    <span>Working on something big? Turn <strong>Grug swarm on</strong> for this thread — the picked model decides whether to keep the task in-context or hand parts to workers.</span>
    <button type="button" class="link" data-action="set-agents-mode" data-value="on">Turn Grug swarm on</button>
    <button type="button" class="icon" data-action="dismiss-swarm-nudge" title="Dismiss" aria-label="Dismiss">×</button>
  </div>`;
}

/* ─── Live banner + post-completion summary ─── */

/// The swarm progress surface, rendered above the transcript. Returns "" when
/// there's no swarm state for the active session. While the run is active
/// (launching/running), shows the live wave grid; once terminal
/// (completed/failed/cancelled), collapses to a summary card with an expandable
/// child list. A dismiss (×) clears the terminal card.
///
/// The banner sits in `.chat-workspace` grid row 1 (shared with the
/// error/approval banners), above the scrollable transcript (row 3), so it
/// stays visible by layout — no sticky/fixed positioning needed. A separate
/// sticky chip was tried and removed: `position: sticky` was dead CSS (the
/// workspace uses `overflow: hidden`, not scroll), and the banner is already
/// pinned by the grid.
export function swarmBanner() {
  const s = swarmForSession();
  if (!s) return "";
  const active = s.status === "launching" || s.status === "running";
  return active ? liveBanner(s) : summaryCard(s);
}

// ─── Chat-run subagents (Grug Agents) ───
// A chat send that delegated to `grug_agent` children shows a compact strip
// above the transcript — OUTSIDE the swarm banner, which stays a swarm-launch
// surface. Live children get one row each; finished ones collapse into a chip
// per (specialist, phase). The full child cards (timelines, receipts,
// approvals) live in the DELEGATION window, the same floating surface a
// launched swarm's waves render into (render/swarm-window.js), so both
// delegation families share one geometry slot, one open/close contract, and
// one card renderer.

export function chatSubagentsStrip() {
  const mirror = chatSubagentsFor(state.selectedSessionId);
  if (!mirror || mirror.stripDismissed) return "";
  const swarmIds = new Set(Object.values(swarmForSession()?.waves || {}).flatMap((wave) =>
    wave.children.map((child) => child.childSessionId)));
  const children = Object.values(mirror.waves || {})
    .sort((a, b) => a.waveIndex - b.waveIndex)
    .flatMap((wave) => wave.children || []).filter((child) => !swarmIds.has(child.childSessionId));
  if (!children.length) return "";
  // Settled phases are terminal: no spinner, no Stop button. A child that ran
  // out of turns or was stopped is finished until someone respawns it — it is
  // not still working, and it is not a failure either. `unknown` is a row
  // rebuilt from the thread's delegation records that carries no terminal
  // status: it is not evidence of a live run, so it never spins or offers Stop.
  const done = children.filter((c) => c.phase === "completed").length;
  // Live children keep one row each — their activity line is the reason the
  // strip exists while a run is in flight. Finished ones carry no per-child
  // information beyond specialist + phase, so they fold into one chip per
  // (specialist, phase): a 30-worker wave costs two chips, not 30 rows.
  // "Details" opens the delegation window for the full card list.
  const live = children.filter((c) => childPhaseIsLive(c.phase || "started"));
  const settled = children.filter((c) => !childPhaseIsLive(c.phase || "started"));
  const rows = live.map((child) => {
    const phase = child.phase || "started";
    const stop = child.childSessionId && isUuid(child.childSessionId)
      ? `<button type="button" class="link swarm-child-stop-inline" data-action="stop-child" data-session="${esc(child.childSessionId)}" title="Stop this subagent">Stop</button>`
      : "";
    const now = childLivePreview(child);
    return `<div class="chat-subagents-row swarm-child--${esc(phase)}">
      <span class="chat-subagents-phase">${childPhaseMark(phase)}</span>
      <code class="swarm-child-specialist">${esc(child.specialist)}</code>
      <span class="chat-subagents-live" title="${now ? esc(now.title) : ""}">${now ? esc(now.label) : esc(CHILD_PHASE_LABELS[phase] || phase)}</span>
      ${stop}
    </div>`;
  }).join("");
  const chips = settledChildGroups(settled).map(settledChildChip).join("");
  return `<section class="chat-subagents" aria-label="Delegated workers">
    <div class="chat-subagents-head">
      <span class="chat-subagents-title">Delegated workers</span>
      <span class="chat-subagents-count">${done}/${children.length} done</span>
      <button type="button" class="link" data-action="toggle-delegation-window" title="Open the delegation window — every child this thread delegated to">Details</button>
      <button type="button" class="link" data-action="dismiss-chat-subagents" title="Hide this strip — the window and the children's own transcripts stay reachable">Dismiss</button>
    </div>
    ${rows ? `<div class="chat-subagents-rows">${rows}</div>` : ""}
    ${chips ? `<div class="chat-subagents-chips" role="list" aria-label="Finished workers">${chips}</div>` : ""}
  </section>`;
}

/// Finished children grouped by (phase, specialist) in first-seen order.
function settledChildGroups(children) {
  const groups = new Map();
  for (const child of children) {
    const phase = child.phase || "unknown";
    const specialist = child.specialist || "worker";
    const key = `${phase}:${specialist}`;
    const group = groups.get(key);
    if (group) group.count += 1;
    else groups.set(key, { phase, specialist, count: 1 });
  }
  return [...groups.values()];
}

function settledChildChip(group) {
  const hue = specialistHue(group.specialist);
  const hueStyle = hue != null ? ` style="--specialist-hue: ${hue};"` : "";
  const label = CHILD_PHASE_LABELS[group.phase] || group.phase;
  const count = group.count > 1 ? `<span class="chat-subagents-chip-count">×${group.count}</span>` : "";
  return `<span class="chat-subagents-chip swarm-child--${esc(group.phase)}" role="listitem"${hueStyle} title="${esc(group.specialist)} — ${esc(label)}${group.count > 1 ? ` ×${group.count}` : ""}">
    <span class="chat-subagents-phase">${childPhaseMark(group.phase)}</span>
    <code class="swarm-child-specialist">${esc(group.specialist)}</code>
    ${count}
    <span class="chat-subagents-live">${esc(label)}</span>
  </span>`;
}

function liveBanner(s) {
  const planning = s.status === "launching" || Object.keys(s.waves).length === 0;
  // The banner tracks the CHILDREN only: the Big Brain's live thinking streams
  // in the transcript bubble (state/streaming.js via the per-run `oxloop.event`
  // envelopes), and its plan renders in the chat header plan strip. No parent
  // surfaces here. The expanded activity (waves, child cards, wave channel)
  // lives in the floating window — an inline expanded body grew the banner's
  // grid row past the transcript and pushed the composer out of view (§6).
  return `<div class="swarm-banner swarm-banner--compact" role="status" aria-live="polite">
    ${bannerHead(s)}
    ${activityToggle(s, planning, swarmActivityOpen())}
  </div>`;
}

/// The wave channel — the operator's READ side of the sibling board (#732):
/// file claims, interface contracts, and operator notes, live via SSE folds
/// (`wave_note_posted` activities + `swarm.wave_note` events) and polled by
/// `refreshWaveBoard` (state layer) as the recovery path. Rendered only once
/// a wave board exists (`s.board` non-empty); a registered board with no
/// notes yet shows the empty-state hint so the surface is discoverable
/// before the first note lands. While the run is active the block also
/// carries the operator's note composer — the lightweight mid-wave control
/// (no transcript append, no planner turn; the Steer path is the heavy one).
export function boardBlock(s) {
  const waves = Array.isArray(s.board) ? s.board : [];
  if (!waves.length) return "";
  const total = waves.reduce(
    (n, wave) => n + (Array.isArray(wave.notes) ? wave.notes.length : 0),
    0
  );
  const live = isSwarmActive(s.sessionId);
  const body = total
    ? waves.map((wave) => boardWave(wave, waves.length > 1)).join("")
    : `<p class="swarm-board-empty">No notes yet — sibling claims, contracts, and your notes land here.</p>`;
  const composer = live
    ? `<div class="swarm-board-composer">
        <input type="text" maxlength="4000" autocomplete="off" placeholder="Note the wave — children read it within one iteration…" aria-label="Post a note to the live wave board">
        <button type="button" data-action="post-wave-note">Post</button>
      </div>`
    : "";
  return `<section class="swarm-board" aria-label="Wave channel">
    <div class="swarm-board-head"><strong>Wave channel</strong><span>${total} note${total === 1 ? "" : "s"}${s.boardHistorical ? " · trail" : ""}</span></div>
    ${body}
    ${composer}
  </section>`;
}

/// One live wave's notes. The wave label only renders when more than one
/// wave is present (a single wave's notes need no grouping chrome). Both
/// live and trail waves carry their true run wave index.
function boardWave(wave, label) {
  const notes = Array.isArray(wave.notes) ? wave.notes : [];
  return `${label && wave.wave != null ? `<div class="swarm-board-wave-label">Wave ${esc(String(wave.wave))}</div>` : ""}${notes.map((note) => boardNote(note)).join("")}`;
}

function boardNote(note) {
  // Operator notes (steer or direct board post) carry a distinct tint so the
  // operator can spot what reached the board vs. what siblings posted.
  const steer = String(note.author || "").startsWith("operator");
  const at = note.at ? new Date(note.at) : null;
  const time = at && !Number.isNaN(at.getTime())
    ? at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" })
    : "";
  // Per-author hue (the same hash the child cards use) so one worker's notes
  // group visually across the feed.
  const hue = steer ? null : specialistHue(note.author);
  const hueStyle = hue != null ? ` style="--specialist-hue: ${hue};"` : "";
  return `<div class="swarm-board-note${steer ? " swarm-board-note--steer" : ""}" data-action="toggle-board-note" title="${esc(note.message || "")}"${hueStyle}>
    <span class="swarm-board-author" title="${esc(note.author || "")}">${esc(note.author || "unknown")}</span>
    <span class="swarm-board-msg">${esc(note.message || "")}</span>
    ${time ? `<time>${esc(time)}</time>` : ""}
  </div>`;
}

/// Failed children across every wave — the same predicate the wave rows use,
/// so the collapsed summary head and the expanded grid can't disagree.
function failedChildren(s) {
  return Object.values(s.waves || {}).reduce(
    (n, wave) => n + wave.children.filter((c) => c.phase === "failed").length,
    0
  );
}

function summaryCard(s) {
  const totals = summaryTotals(s);
  const status = s.status === "failed" ? "failed"
    : s.status === "cancelled" ? "cancelled"
    : s.status === "interrupted" ? "interrupted"
    : s.status === "timed_out" ? "timed_out"
    : "completed";
  // Honest completion (the #482/#487 family): a swarm whose children failed
  // must not read as a clean "completed" — the meta line folds in the failed
  // count and the dot shifts to warn, so the collapsed default view says
  // what the wave grid shows when expanded.
  const failed = failedChildren(s);
  const dotStatus = status === "completed" && failed > 0 ? "warn" : status;
  const failureLine = failed > 0 ? ` · ${failed} failed` : "";
  const statusLabel = status === "failed" ? "Swarm failed"
    : status === "cancelled" ? "Swarm cancelled"
    : status === "interrupted" ? "Swarm interrupted"
    : status === "timed_out" ? "Swarm timed out"
    : "Swarm completed";
  const errorLine = s.error ? `<p class="swarm-summary-error">${esc(s.error)}</p>` : "";
  const actions = status === "failed"
    ? `<div class="swarm-summary-actions"><button type="button" data-action="retry-swarm">Retry swarm</button><button type="button" data-action="set-agents-mode" data-value="off">Turn Grug swarm off</button></div>`
    : `<div class="swarm-summary-actions"><button type="button" data-action="set-agents-mode" data-value="off">Turn Grug swarm off</button></div>`;
  // Keep the wave grid available after completion, but collapsed by default so
  // a large swarm does not push the transcript out of view. Each card carries
  // an "Open thread" link for navigation to a child's own thread — the single
  // roster, not a duplicate list. The wave channel rides the same toggle: on a
  // terminal swarm `s.board` is the durable trail (#758), and it stays one
  // expand away instead of vanishing with the live board.
  // The wave grid + durable board trail live in the floating window; the
  // toggle opens it. A terminal swarm's `s.board` is the durable trail (#758),
  // so the window shows the closed-loop story instead of it vanishing.
  const hasActivity = Object.keys(s.waves || {}).length > 0
    || (Array.isArray(s.board) && s.board.length > 0);
  return `<div class="swarm-banner swarm-summary" data-swarm-status="${esc(status)}">
    <div class="swarm-summary-head">
      <div class="swarm-summary-title">
        <span class="swarm-status-dot swarm-status-dot--${esc(dotStatus)}"></span>
        <strong>${statusLabel}</strong>
        <span class="swarm-summary-meta">${totals}${failureLine}</span>
      </div>
      <button type="button" class="icon" data-action="dismiss-swarm" title="Dismiss" aria-label="Dismiss">×</button>
    </div>
    ${goalLine(s)}
    ${errorLine}
    ${actions}
    ${hasActivity ? activityToggle(s, false, swarmActivityOpen()) : ""}
  </div>`;
}

/// The goal the swarm was asked to do. The banner showed it live (
/// gave it the hover title); the summary card must keep stating it after the
/// banner is dismissed — the launch handler stores the goal only in
/// `swarm_runs.goal` + the Big Brain's prompt, never a transcript message, so
/// once dismissed the summary is the ONLY place the goal remains reachable.
function goalLine(s) {
  if (!s.goal) return "";
  return `<p class="swarm-summary-goal" title="${esc(String(s.goal))}">${esc(truncate(String(s.goal), 120))}</p>`;
}

function activityToggle(s, planning, expanded) {
  const children = totalChildren(s);
  const pendingApprovals = Object.values(s.waves || {}).flatMap((wave) => wave.children || [])
    .filter((child) => child.pendingApproval).length;
  const summary = planning
    ? "Preparing children"
    : children
      ? `${children} child${children === 1 ? "" : "ren"} · ${Object.keys(s.waves || {}).length} wave${Object.keys(s.waves || {}).length === 1 ? "" : "s"}`
      : "Waiting for child activity";
  const approval = pendingApprovals ? ` · ${pendingApprovals} approval${pendingApprovals === 1 ? "" : "s"}` : "";
  const open = expanded === true || s.activityExpanded === true;
  return `<div class="swarm-activity-toggle"><span><span class="swarm-activity-summary">${esc(summary)}${esc(approval)}</span>${s.subscribeError ? `<small class="swarm-activity-warning">Live updates unavailable</small>` : ""}</span><button type="button" class="ghost" data-action="toggle-swarm-activity" aria-expanded="${open}">${open ? "Hide activity" : "Show activity"}</button></div>`;
}

/// Header row shared by the live banner: goal (truncated), status pill, and
/// live token/duration totals once known. The goal span carries the FULL goal
/// in its title so a long goal's text stays reachable past the 120-char
/// truncation (the #483 disclosure family — the banner was the last holdout).
function bannerHead(s) {
  const goal = esc(truncate(s.goal, 120));
  const pill = swarmStatusPill(s.status);
  const totalsLine = liveTotals(s);
  return `<div class="swarm-banner-head">
    <div class="swarm-banner-goal">
      <span class="swarm-banner-label">Swarm</span>
      <span class="swarm-banner-goal-text" title="${esc(s.goal || "")}">${goal}</span>
    </div>
    <div class="swarm-banner-meta">${pill}${totalsLine}</div>
  </div>`;
}

/// Status pill for the active banner. "Launching…" before any wave event,
/// "Running · wave N" once waves land.
function swarmStatusPill(status) {
  const s = swarmForSession();
  if (status === "launching" || !s || Object.keys(s.waves).length === 0) {
    return `<span class="swarm-pill swarm-pill--live"><span class="thinking-dots"><span></span><span></span><span></span></span> Launching</span>`;
  }
  const waveCount = Object.keys(s.waves).length;
  return `<span class="swarm-pill swarm-pill--live"><span class="spinner"></span> Running · wave ${waveCount}</span>`;
}

/// "N children · 12.4k tokens · 45s" — shown live in the banner head once the
/// first wave lands, and as the static meta on the summary card.
function liveTotals(s) {
  const children = totalChildren(s);
  const bits = [];
  if (children > 0) bits.push(`${children} ${children === 1 ? "child" : "children"}`);
  const tokens = aggregateTokens(s);
  if (tokens != null) bits.push(`${formatTokens(tokens)} tokens`);
  // Live elapsed time while running; known duration once complete.
  const ms = s.durationMs ?? (s.status === "running" || s.status === "launching" ? elapsedMs(s) : null);
  if (ms != null) bits.push(humanDuration(ms / 1000));
  const totals = bits.length ? `<span class="swarm-totals">${esc(bits.join(" · "))}</span>` : "";
  // A collapsed banner must still say the swarm is blocked on the operator —
  // a prompt-policy child waiting at a gate otherwise reads as slow work.
  // Appended outside the escaped join so the chip keeps its own styling.
  const waiting = waitingApprovals(s);
  const chip = waiting > 0 ? `<span class="swarm-approval-wait" role="alert">${waiting} ${waiting === 1 ? "approval" : "approvals"} waiting</span>` : "";
  return totals + chip;
}

/// Children across all waves currently holding a pending approval card.
function waitingApprovals(s) {
  return Object.values(s?.waves || {}).reduce(
    (n, wave) => n + (wave.children || []).filter((c) => c.pendingApproval).length,
    0,
  );
}

function summaryTotals(s) {
  const children = totalChildren(s);
  const bits = [];
  if (children > 0) bits.push(`${children} ${children === 1 ? "child" : "children"}`);
  const tokens = aggregateTokens(s);
  if (tokens != null) bits.push(`${formatTokens(tokens)} tokens`);
  // The finalize rollup (3-up plan Phase 3b): "1.2M tok · 91% cache" — the
  // operator sees the launch's real bill immediately, not in an audit. The
  // rate is coverage-gated server-side: null means the provider reported no
  // breakdown, rendered "n/a", never a fake 0%.
  const rollup = s.tokenRollup;
  if (rollup && rollup.planner_tokens != null && rollup.child_tokens != null) {
    const total = (rollup.planner_tokens || 0) + (rollup.child_tokens || 0);
    const rate = rollup.cache_hit_rate_bps != null
      ? `${Math.round(rollup.cache_hit_rate_bps / 100)}% cache`
      : "cache n/a";
    bits.push(`${formatTokens(total)} tok · ${rate}`);
  }
  const ms = s.durationMs ?? elapsedMs(s);
  if (ms != null) bits.push(humanDuration(ms / 1000));
  return bits.length ? `· ${esc(bits.join(" · "))}` : "";
}

/// The pre-wave row — shown expanded before the first swarm.progress event
/// lands. Child-focused: the Big Brain's thinking streams in the transcript
/// bubble, so this only orients the operator toward the children and keeps
/// the reconnect/error note reachable.
export function planningRow(s) {
  const note = s.reconnecting
    ? `<p class="swarm-subscribe-error"><span class="spinner spinner--mini"></span> Reconnecting to live progress — ${esc(s.subscribeError || "connection dropped")}. The run continues in the background.</p>`
    : s.subscribeError
      ? `<p class="swarm-subscribe-error">Live progress unavailable — ${esc(s.subscribeError)}. The run continues; the integrated answer will appear when it finishes.</p>`
      : "";
  return `<div class="swarm-planning">
    <span class="spinner"></span>
    <span><strong>Preparing children…</strong><small>The first wave spawns on isolated worktrees shortly — the Big Brain's thinking streams in the transcript. <span class="swarm-elapsed">${esc(humanDuration(elapsedMs(s) / 1000))}</span> elapsed.</small></span>
    ${note}
  </div>`;
}

/// Whether the floating swarm-activity window is open — the banner toggle's
/// expanded state reads from the window, not from banner state.
export function swarmActivityOpen() {
  return state.floatWindows?.swarm?.open === true;
}

/// The wave grid: one labeled row per wave (sorted ascending), each containing
/// a responsive grid of child cards.
export function wavesBlock(s, { workerList = false } = {}) {
  if (workerList) {
    const children = Object.values(s.waves).flatMap((wave) => wave.children.map((child) => childCard(s, wave, child)));
    return `<div class="swarm-wave-grid">${children.join("")}</div>`;
  }
  const waves = Object.values(s.waves).sort((a, b) => a.waveIndex - b.waveIndex);
  return `<div class="swarm-waves">${waves.map((wave) => waveRow(s, wave)).join("")}</div>`;
}

function waveRow(s, wave) {
  const done = wave.children.filter((c) => c.phase === "completed").length;
  const failed = wave.children.filter((c) => c.phase === "failed").length;
  const total = wave.size || wave.children.length;
  const progress = total > 0 ? `${done}/${total} done${failed ? ` · ${failed} failed` : ""}` : `${wave.children.length} spawned`;
  return `<div class="swarm-wave">
    <div class="swarm-wave-head"><span class="swarm-wave-label">Wave ${wave.waveIndex}</span><span class="swarm-wave-progress">${esc(progress)}</span></div>
    <div class="swarm-wave-grid">${wave.children.map((child) => childCard(s, wave, child)).join("")}</div>
  </div>`;
}

// A stable hue per specialist name so children with the same specialist visually
// group within a wave (e.g. two "researcher" cards share a tint). Cheap: a
// 32-bit hash of the name → hue degrees, applied as an inline CSS custom prop.
function specialistHue(name) {
  const text = String(name || "");
  let hash = 0;
  for (let i = 0; i < text.length; i += 1) {
    hash = (hash * 31 + text.charCodeAt(i)) % 360;
  }
  return text ? (hash % 360) : null;
}

// One preview line of a live child's rolling text, or "" — whitespace
// collapsed, tail-kept so it reads as "what is it doing NOW".
function previewTail(text) {
  const collapsed = String(text || "").replace(/\s+/g, " ").trim();
  return collapsed ? collapsed.slice(-120) : "";
}

/// The child's live "now" line: the running tool, else the tail of its
/// thinking/writing (folded by state/chat-subagents.js), else the newest
/// status note, else null. The transcript owns the full text — this is the
/// liveness signal that a reasoning child was missing (tools were its only
/// visible activity).
function childLivePreview(child) {
  if (child.activeTool) {
    return { label: child.activeTool.name, title: child.activeTool.name };
  }
  const thinking = previewTail(child.thinkingTail);
  if (thinking) return { label: `thinking · ${thinking}`, title: thinking };
  const text = previewTail(child.textTail);
  if (text) return { label: text, title: text };
  if (child.statusNote) {
    return { label: child.statusNote, title: child.statusNote };
  }
  return null;
}

function childTools(child) {
  // Live activity row (streaming-order plan follow-up — child-card expansion
  // shares the chat bubble's row renderer): the running call renders as an
  // open spinner row keyed to the child session, not a bespoke chip.
  const childRowSession = child.childSessionId || `child-${child.childIndex ?? "?"}`;
  const activeTool = child.activeTool
    ? liveToolRow({ ...child.activeTool, done: false }, childRowSession)
    : "";
  // Completed-call rows: expandable <details> rows carrying the same evidence
  // body as chat (error line, output preview, raw arguments). Failed rows
  // default open so a child's failure is legible without expanding anything.
  const timeline = (child.toolTimeline || []).length
    ? `<div class="swarm-child-timeline">${child.toolTimeline.slice(-3).map((t) =>
        liveToolRow({ ...t, done: true }, childRowSession)
      ).join("")}</div>`
    : "";
  return activeTool + timeline;
}

// Run and Delegations may both show a worker. Only visit mounted cards;
// neither the parent transcript nor a sibling's tool evidence needs a diff.
export function renderWorkerCards(dirty) {
  for (const root of [document.getElementById("chatWorkspace"), document.getElementById("floatWindowHost")]) {
    if (!root) continue;
    for (const card of root.querySelectorAll("[data-chat-worker]")) {
      const update = dirty.get(card.dataset.chatWorker);
      if (!update || !childPhaseIsLive(update.child.phase)) continue;
      const { child, tools } = update;
      const preview = childLivePreview(child);
      const line = card.querySelector(".swarm-child-now");
      const text = preview?.label || "";
      if (line.textContent !== text || line.title !== (preview?.title || "")) {
        invalidatePatch(root);
        line.textContent = text;
        line.title = preview?.title || "";
        line.hidden = !preview;
      }
      if (tools) {
        invalidatePatch(root);
        patch(card.querySelector("[data-worker-tools]"), childTools(child), { force: true });
      }
    }
  }
}

// How many wave-channel notes carry this child's author label — the
// per-child communication stat on the card. The orchestrator stamps every
// child post with `worker <child_index> (<specialist>)`, so the count falls
// out of the board itself; no extra state or schema. Operator notes never
// match a child label (different author namespace).
function childNoteCount(s, child) {
  const label = `worker ${child.childIndex} (${child.specialist})`;
  const waves = Array.isArray(s.board) ? s.board : [];
  return waves.reduce(
    (n, wave) => n + (Array.isArray(wave.notes) ? wave.notes.filter((note) => note.author === label).length : 0),
    0,
  );
}

/// One child card. Click-to-expand on completed/failed children lazy-loads the
/// child's flight receipt (final_response + tokens) inline so the user can
/// inspect a child's output without leaving the run. The expand state lives in
/// `s.expanded[waveKey:childIndex]` (managed by toggleChildExpand in the state
/// layer). Started (in-flight) children are not expandable.
function childPhaseMark(phase) {
  if (childPhaseIsLive(phase)) return `<span class="spinner spinner--mini" aria-label="Working"></span>`;
  if (phase === "completed") return icon("check");
  if (phase === "failed") return icon("close");
  if (phase === "cancelled") return icon("stop");
  if (phase === "unknown") return "—";
  return icon("warning");
}

function childCard(s, wave, child) {
  const phase = child.phase || "started";
  const live = childPhaseIsLive(phase);
  const phaseMark = childPhaseMark(phase);
  const source = s.cardSource || "swarm";
  const label = "worker";
  const hue = specialistHue(child.specialist);
  const hueStyle = hue != null ? ` style="--specialist-hue: ${hue};"` : "";
  const expandable = !!CHILD_PHASE_LABELS[phase] && phase !== "unknown";
  const key = `${wave.waveIndex}:${child.childIndex}`;
  const expanded = s.expanded?.[key];
  const stateAttr = expanded ? " open" : "";
  const expandableCls = expandable ? " swarm-child--expandable" : "";
  const expandedBody = expandable && expanded ? childExpandBody(expanded, wave.waveIndex, child.childIndex, source) : "";
  // The toggle trigger lives on a dedicated head element (NOT the wrapping
  // card) so the action buttons below it — Review, Open thread, Approve/Deny —
  // are siblings, not descendants of a role="button". Nesting interactive
  // buttons inside a role="button" is invalid HTML and makes click targets
  // unpredictable (a padding click around Review would toggle expansion).
  // Mirrors the scorecard's task-result-head split.
  const headAttr = expandable
    ? ` data-action="toggle-expand-child" data-source="${source}" data-wave="${esc(String(wave.waveIndex))}" data-child="${esc(String(child.childIndex))}" role="button" tabindex="0" aria-expanded="${expanded ? "true" : "false"}" aria-label="Inspect ${esc(child.specialist || label)} output"`
    : "";
  // "Review" button for children that captured an artifact. A
  // `no_changes` child (denied write, read-only, clean worktree) has nothing
  // to review or apply — its honest state renders inline instead (R30).
  // A `failed` (max-iterations) child with a captured artifact also offers
  // Review: capture now runs for capped-out children with a dirty worktree,
  // so their work is reviewable instead of stranded (the button key is the
  // integration state, not the phase).
  const noChanges = child.integrationState === "no_changes";
  const reviewBtn = (phase === "completed" || phase === "failed") && s.swarmRunId && child.integrationState === "pending_review"
    ? `<button type="button" class="swarm-child-review" data-action="review-artifact" data-child="${esc(String(child.childIndex))}" data-run="${esc(s.swarmRunId)}" title="Review and apply child changes">Review</button>`
    : "";
  const noChangesNote = phase === "completed" && noChanges
    ? `<span class="swarm-child-nochanges">no changes</span>`
    : "";
  // Per-child stop (P3): kill ONE misbehaving child while the parent run
  // lives on — the reverse of the parent→child cancel propagation. Posts to
  // the child session's own oxloop cancel route (the child is a real session
  // with an active supervised run), which finalizes the child `cancelled`
  // while siblings and the parent continue. Only for live children with a
  // server-issued session id.
  const stopChild = live && child.childSessionId && isUuid(child.childSessionId)
    ? `<button type="button" class="swarm-child-stop" data-action="stop-child" data-session="${esc(child.childSessionId)}" title="Stop this child — the swarm run and its siblings continue">Stop</button>`
    : "";
  // "Open thread" link: jump to the child's own chat thread. Only rendered
  // when the child session id is a valid UUID (a non-UUID id didn't come from
  // the server and must never be interpolated into a URL). This is the single
  // navigation affordance to a child thread.
  const openThread = child.childSessionId && isUuid(child.childSessionId)
    ? `<button type="button" class="swarm-child-open" data-action="select-session" data-session="${esc(child.childSessionId)}" title="Open this child's thread">Open thread</button>`
    : "";
  // Pending approval: actionable from the parent swarm surface without
  // navigating to the child thread. The resolve handler sends the decision
  // to the authoritative child session via the approval id (P5.12).
  //
  // Only render actionable Approve/Deny buttons when the child session id is a
  // valid UUID — a non-UUID id didn't come from the server and must never be
  // interpolated into a URL path. See AUDIT_REPORT.md [P1] injection.
  const pendingChildSession = child.pendingApproval?.childSessionId;
  const approvalValid = pendingChildSession && isUuid(pendingChildSession);
  const approval = live && child.pendingApproval
    ? `<div class="swarm-child-approval" role="alert">
        <div class="swarm-child-approval-head"><strong>${esc(child.pendingApproval.toolName)}</strong> wants to run</div>
        <code class="swarm-child-approval-preview">${esc(truncate(child.pendingApproval.preview, 120))}</code>
        ${approvalArgumentsDetails(child.pendingApproval)}
        <div class="approval-actions">
          ${approvalValid
            ? `<button type="button" class="primary" data-action="resolve-child-approval" data-approval="${esc(child.pendingApproval.approvalId)}" data-approved="true" data-session="${esc(pendingChildSession)}">Approve</button>
          <button type="button" class="ghost" data-action="resolve-child-approval" data-approval="${esc(child.pendingApproval.approvalId)}" data-approved="false" data-session="${esc(pendingChildSession)}">Deny</button>`
            : `<span class="muted">Resolve this approval from the child thread.</span>`}
        </div>
      </div>`
    : "";
  // Wave-channel stat: notes this child posted (matched by its worker-label
  // author on the board). Communication engagement at a glance — a silent
  // child among chatty siblings is exactly what the operator needs to see.
  const posted = childNoteCount(s, child);
  const notesChip = posted
    ? `<span class="swarm-child-notes" title="Notes this child posted to the wave channel">${posted} note${posted === 1 ? "" : "s"}</span>`
    : "";
  // The live now-line (thinking/text tail, status note) — only while the
  // child runs; a settled card shows its receipt on expand instead.
  const nowLine = live ? childLivePreview(child) : null;
  const worker = live && source === "chat" ? ` data-chat-worker="${esc(child.childSessionId)}"` : "";
  const tools = live ? childTools(child) : "";
  return `<div class="swarm-child swarm-child--${esc(phase)}${expandableCls} swarm-child--wave-${esc(String(wave.waveIndex))}"${hueStyle}${stateAttr}${worker} title="${expandable ? "Click to inspect this child's output" : esc(child.taskPreview)}">
    <div class="swarm-child-head"${headAttr}>
      <div class="swarm-child-status">${phaseMark}</div>
      <div class="swarm-child-body">
        <code class="swarm-child-specialist">${esc(child.specialist)}</code>
        ${notesChip}
        ${!live && CHILD_PHASE_LABELS[phase] ? `<span class="swarm-child-notes">${CHILD_PHASE_LABELS[phase]}</span>` : ""}
        <p class="swarm-child-task">${esc(truncate(child.taskPreview, 140))}</p>
        ${nowLine || worker ? `<p class="swarm-child-now" title="${esc(nowLine?.title || "")}"${nowLine ? "" : " hidden"}>${esc(nowLine?.label || "")}</p>` : ""}
      </div>
    </div>
    <div class="swarm-child-extra">
      ${worker ? `<div data-worker-tools>${tools}</div>` : tools}${approval}
      ${reviewBtn}${noChangesNote}${stopChild}${openThread}
      ${expandedBody}
    </div>
  </div>`;
}

/// The expand panel rendered inside a child card once its receipt is loaded.
/// `entry` is { loading, error, receipt }; waveKey + childIndex let the error
/// branch offer an inline Retry (mirrors the scorecard's retry-receipt).
export function childExpandBody(entry, waveKey, childIndex, source = "swarm") {
  if (entry.loading) {
    return `<div class="swarm-child-expand"><span class="spinner spinner--mini"></span><span>Loading child output…</span></div>`;
  }
  if (entry.error) {
    // `retryable: false` is the producer saying "this is an absence, not a
    // failure to reach" (no receipt recorded, child session gone) — the lookup
    // would return the same answer. Transport failures stay retryable, and so
    // does a receipt the gateway no longer holds: `isGoneError` covers the 404.
    const permanent = entry.retryable === false || isGoneError(entry.error);
    const retryBtn = !permanent && waveKey != null && childIndex != null
      ? ` <button type="button" class="link" data-action="retry-child-receipt" data-source="${source}" data-wave="${esc(String(waveKey))}" data-child="${esc(String(childIndex))}">Retry</button>`
      : "";
    const goneNote = permanent
      ? `<span class="muted">This output is no longer available.</span>`
      : "";
    return `<div class="swarm-child-expand swarm-child-expand--error">${esc(entry.error)}${goneNote}${retryBtn}</div>`;
  }
  const r = entry.receipt || {};
  // Prefer the final response; fall back to the persisted error (e.g. "LLM
  // error: Failed to parse tool arguments…") so a failed child shows why it
  // died instead of the unhelpful "No text output recorded." Only when neither
  // is present do we show the empty placeholder.
  // Render the final response as markdown (matching the transcript) so code
  // blocks, lists, and headings the model produced survive — the class says
  // markdown-body, the old esc() flattened it to a text blob. final_response
  // is trusted model output from the flight receipt, not user input.
  const body = r.final_response
    ? `<div class="swarm-child-output markdown-body">${renderMarkdown(r.final_response)}</div>`
    : r.error
      ? `<div class="swarm-child-output swarm-child-output--error">${esc(r.error)}</div>`
      : `<div class="swarm-child-output swarm-child-output--empty">No text output recorded.</div>`;
  const meta = childReceiptMeta(r);
  // Loaded case stacks meta above the output (the one-line loading/error
  // branches stay as a centered row via the base .swarm-child-expand rule).
  return `<div class="swarm-child-expand swarm-child-expand--loaded">${meta}${body}</div>`;
}

// A compact one-line meta row for an expanded child: tokens, tool calls,
// duration, model. Mirrors the summary-card totals chrome.
function childReceiptMeta(r) {
  const bits = [];
  if (r.total_tokens != null) bits.push(`${formatTokens(r.total_tokens)} tokens`);
  if (r.total_tool_calls != null) bits.push(`${r.total_tool_calls} tool call${r.total_tool_calls === 1 ? "" : "s"}`);
  if (r.duration_ms != null) bits.push(humanDuration(r.duration_ms / 1000));
  if (r.model) bits.push(r.model);
  return bits.length ? `<p class="swarm-child-meta">${esc(bits.join(" · "))}</p>` : "";
}

/* ─── Helpers ─── */

// Total child entries across all waves (each phase counts once per child).
function totalChildren(s) {
  return Object.values(s.waves).reduce((sum, w) => sum + w.children.length, 0);
}

// Sum of child token counts if tracked; falls back to the run-level total from
// swarm.completed/POST. We don't currently get per-child tokens on the
// progress event, so the run-level total is the source of truth.
function aggregateTokens(s) {
  return s.tokensUsed ?? null;
}

function elapsedMs(s) {
  const end = s.completedAt ?? Date.now();
  return Math.max(0, end - (s.startedAt ?? end));
}
