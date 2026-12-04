// Brain Router (Auto mode) render surface: the decision badge that sits above
// the chat transcript while a router run is live, and the summary card after
// it completes. Mirrors `render/swarm.js`'s banner but far lighter — a router
// run is one decision + one turn, so the banner shows the chosen brain, the
// engine's rationale, and the run status.
//
// Pure HTML-string builders over `state.router` (populated by state/router.js),
// diffed into the DOM by morphdom in renderChat. Visual contract: reuses the
// `.router-banner` chrome so Auto reads as a first-class OxAgent surface, not a
// pasted-on widget.

import { state, esc, routerForSession, formatTokens, durationMsText } from "../state.js";
import { simpleModal, beginModalLoad, modalLoadAlive } from "./_internal.js";
import { loadBrainRouterSettings } from "../api.js";

const ENGINE_LABEL = {
  prompt: "Router model",
  deterministic: "Heuristic",
  classifier: "Decision model",
  manual: "Manual",
};

// One-line plain-English description of each routing strategy. Shown under the
// engine <select> in the Auto settings modal so the tradeoff is visible before
// the user commits. Kept here (not in config) because it's a UI concern.
const ENGINE_DESCRIPTION = {
  prompt: "A small model reads the message and picks the best brain. Most accurate, costs a routing call per turn.",
  deterministic: "Keyword + length rules (ports the original auto-router). Free, fastest, least nuanced.",
  classifier: "A bound decision provider answers one typed choice over the roster (hosted or offline classifier, no decoder call). Falls back to Heuristic when unbound.",
};

/// Plain-English description of a routing strategy. Used by the modal's engine
/// <select> change handler to live-update the description text without a
/// re-render. Returns "" for unknown keys so the caller can clear the field.
export function engineDescription(key) {
  return ENGINE_DESCRIPTION[key] || "";
}

const PRIORITY_MIN = -10;
const PRIORITY_MAX = 10;

/// Entry point — renders the live banner during a run and the summary card
/// after it completes. Returns "" when no router state exists for the active
/// session. Called from renderChat alongside `swarmBanner`.
export function routerBanner() {
  const r = routerForSession();
  if (!r) return "";
  const active = r.status === "launching" || r.status === "running";
  return active ? liveBanner(r) : summaryCard(r);
}

function decisionBadge(r) {
  const d = r.decision;
  if (!d) {
    // Match the established thinking-dots pattern (three empty spans for the
    // animated dots + a sibling label), as liveBanner does below. The old
    // markup put "Routing" as the .thinking-dots text content, which the CSS
    // treats as the dots row — producing malformed/no visible label.
    const dots = '<span class="thinking-dots"><span></span><span></span><span></span></span>';
    return `<span class="router-badge router-badge--thinking">${dots} Routing</span>`;
  }
  const role = d.chosen_role === "small" ? "Small Brain" : "Big Brain";
  const engine = ENGINE_LABEL[d.strategy] || d.strategy || "Router";
  const confidence = typeof d.confidence === "number" ? `${Math.round(d.confidence * 100)}%` : "";
  const rationale = d.rationale ? esc(d.rationale) : "";
  const tokens = d.router_tokens ? `· ${formatTokens(d.router_tokens)} to route` : "";
  // Pick-and-pin: the winner is pinned to the session, so later messages run
  // on it without another router call. A previous pin that differs means the
  // model changed mid-thread — the provider prefix cache resets.
  const cacheReset = r.pinned && r.previousAgent && r.previousAgent !== d.chosen_agent;
  const pin = r.pinned
    ? `<span class="router-badge-rationale">pinned for this chat${cacheReset ? " — model changed, prefix cache resets" : ""}</span>`
    : "";
  return `<span class="router-badge router-badge--${d.chosen_role}">
    <span class="router-badge-agent">→ ${esc(d.chosen_agent || "?")}</span>
    <span class="router-badge-role">${role}</span>
    <span class="router-badge-engine">${engine}${confidence ? ` · ${confidence}` : ""} ${tokens}</span>
    ${pin}
    ${rationale ? `<span class="router-badge-rationale">${rationale}</span>` : ""}
  </span>`;
}

function liveBanner(r) {
  const dots = '<span class="thinking-dots"><span></span><span></span><span></span></span>';
  return `<div class="router-banner router-banner--live" role="status" aria-live="polite">
    <div class="router-banner-row">
      ${decisionBadge(r)}
      <span class="router-banner-status">${dots}<span class="router-banner-status-label">${r.status === "launching" ? "Routing" : "Running"}</span></span>
    </div>
  </div>`;
}

function summaryCard(r) {
  const statusLabel = {
    completed: "Completed",
    failed: "Failed",
    cancelled: "Cancelled",
  }[r.status] || r.status;
  const statusClass = r.status === "completed" ? "ok" : r.status === "failed" ? "bad" : "muted";
  const tokens = r.tokensUsed != null ? `${formatTokens(r.tokensUsed)}` : "";
  const duration = r.durationMs != null ? durationMsText(r.durationMs) : "";
  const error = r.error ? `<div class="router-summary-error">${esc(r.error)}</div>` : "";
  const retry = r.status !== "completed"
    ? `<button type="button" class="router-summary-retry" data-action="retry-router">Retry</button>`
    : "";
  return `<div class="router-banner router-banner--summary" role="status" aria-live="polite">
    <div class="router-banner-row">
      ${decisionBadge(r)}
      <span class="router-summary-status router-summary-status--${statusClass}">${statusLabel}${tokens ? ` · ${tokens}` : ""}${duration ? ` · ${duration}` : ""}</span>
    </div>
    ${error}
    <div class="router-summary-actions">
      <button type="button" class="router-summary-action" data-action="router-history">Decision history</button>
      <button type="button" class="router-summary-action" data-action="dismiss-router">Dismiss</button>
      ${retry}
    </div>
  </div>`;
}

/* ─── Decision history modal (the #763 follow-up consumer) ─── */

// One decision row: the same wording the CLI `sessions router-runs` printer
// uses (`[status] agent (role brain) · strategy · NN% — rationale`), so the
// terminal and desktop reads of the same route agree.
function historyRow(run) {
  const status = run.status || "?";
  const statusClass = status === "completed" ? "ok" : status === "failed" ? "bad" : "muted";
  const chosen = run.chosen_agent || "?";
  const role = run.chosen_role === "small" ? "Small Brain" : run.chosen_role === "big" ? "Big Brain" : run.chosen_role || "?";
  const strategy = run.strategy || "?";
  const confidence = typeof run.confidence === "number" ? `${Math.round(run.confidence * 100)}%` : "";
  const rationale = run.rationale ? esc(run.rationale) : "";
  const excerpt = run.message_excerpt ? `<div class="router-history-excerpt">${esc(run.message_excerpt)}</div>` : "";
  const error = run.error ? `<div class="router-history-error">${esc(run.error)}</div>` : "";
  return `<div class="router-history-row">
    <div class="router-history-line">
      <span class="router-summary-status router-summary-status--${statusClass}">${esc(status)}</span>
      <span class="router-badge-agent">→ ${esc(chosen)}</span>
      <span class="router-badge-role">${esc(role)}</span>
      <span class="router-badge-engine">${esc(strategy)}${confidence ? ` · ${confidence}` : ""}</span>
      ${rationale ? `<span class="router-badge-rationale">${rationale}</span>` : ""}
    </div>
    ${excerpt}${error}
  </div>`;
}

/// The per-session list of the newest 20 router decisions, fetched on demand
/// by the `router-history` action into `state.routerHistory`. Empty state is
/// honest: no Auto turns yet on this session.
export function routerHistoryModal(sessionId) {
  const history = state.routerHistory;
  const runs = history && history.sessionId === sessionId && Array.isArray(history.runs)
    ? history.runs
    : [];
  const body = runs.length
    ? `<div class="router-history">${runs.map(historyRow).join("")}</div>`
    : `<p class="muted">No Auto runs routed on this session yet — send a message in Auto mode and the decision lands here.</p>`;
  simpleModal(
    "Auto Decision History",
    "Every Auto turn's routing choice for this session, newest first — the same read as `oxagent sessions router-runs`.",
    body,
  );
}

/* ─── Auto settings modal ─── */

// The gear-menu "Auto…" modal: pick the routing engine, the router model (the
// "third provider" path), and curate the cohort — which configured brains are
// eligible, each with a priority slider and an execution-only flag. Mirrors the
// gatewaySettingsModal shape (simpleModal + data-form + PATCH save) but with a
// roster table where each row is one available_agents entry.
//
// Cohort semantics: an empty cohort on the backend means "every configured
// agent is eligible." To keep the UI honest, we pre-check every row when the
// cohort is empty and only send the checked rows on save — sending the full
// roster explicitly is equivalent to "all eligible" and survives roster drift.
// The arguments this modal was last rendered with, so a drill-in can rebuild
// exactly the same view on the way back (the replayProviderModal contract).
let lastAutoSettingsArgs = { back: "" };

/// Replay seam for the "Providers…" link INSIDE the Auto settings modal. That
/// link is a recursive drill-in: without a pushed layer, opening Providers from
/// here ended the flow, so the operator had to walk Settings → Advanced → Auto
/// Routing again to finish configuring the surface they were in.
///
/// Re-renders with the modal's own arguments and re-runs the settings load —
/// the roster lists `available_agents`, which a provider added on the way out
/// changes — guarded by the modal-load epoch so a close mid-refresh never
/// reopens the dialog.
export function replayAutoSettingsModal() {
  const args = lastAutoSettingsArgs;
  return () => {
    autoSettingsModal(args);
    const load = beginModalLoad();
    loadBrainRouterSettings()
      .then(() => {
        if (modalLoadAlive(load)) autoSettingsModal(args);
      })
      .catch(() => {
        if (modalLoadAlive(load)) autoSettingsModal(args);
      });
  };
}

export function autoSettingsModal({ back = "" } = {}) {
  lastAutoSettingsArgs = { back };
  const settings = state.routerSettings;
  // Lazy-loaded by openAutoSettings() before this renders, but guard anyway:
  // if the fetch is slow or fails, show a loading state rather than crashing.
  if (!settings) {
    simpleModal("Auto Settings", "Configure how Auto mode routes each message.", `<div class="auto-settings-loading">Loading…</div>`, { back });
    return;
  }
  const engine = settings.engine || "prompt";
  const engineDesc = engineDescription(engine);
  const preferLocal = settings.prefer_local !== false;
  const enabled = settings.enabled !== false;
  const maxChars = settings.max_message_chars ?? 4000;
  const cohortLabel = settings.cohort?.label || "";
  // Build a name → member lookup so the roster rows can read per-member
  // priority / execution_only. Missing = defaults (priority 0, not exec-only).
  const memberByName = new Map(
    (settings.cohort?.members || []).map((m) => [m.name, m]),
  );
  const cohortActive = (settings.cohort?.members || []).length > 0;
  const roster = settings.available_agents || [];
  const routerModel = settings.router_model || "";
  // Router-model candidates: every configured agent, small brains first (the
  // default router is the first small brain). The "(default)" option maps to
  // null on save.
  const routerOptions = [
    { value: "", label: "Default (first small brain)" },
    ...roster
      .slice()
      .sort((a, b) => Number(a.role === "small") !== Number(b.role === "small")
        ? Number(a.role === "small") ? -1 : 1
        : a.name.localeCompare(b.name))
      .map((a) => ({ value: a.name, label: `${a.name} (${a.role}) · ${a.model}` })),
  ];

  const engineOptionsHtml = Object.entries(ENGINE_LABEL)
    .filter(([key]) => key !== "manual")
    .map(([key, label]) => `<option value="${key}" ${engine === key ? "selected" : ""}>${esc(label)} — ${esc(key)}</option>`)
    .join("");
  const routerOptionsHtml = routerOptions
    .map((o) => `<option value="${esc(o.value)}" ${routerModel === o.value ? "selected" : ""}>${esc(o.label)}</option>`)
    .join("");

  const rosterRowsHtml = roster.length
    ? roster.map((agent) => {
        const m = memberByName.get(agent.name);
        // Pre-check every row when the cohort is empty (== "all eligible").
        const included = cohortActive ? Boolean(m) : true;
        const priority = m?.priority ?? 0;
        const execOnly = m?.execution_only ?? false;
        const roleClass = agent.role === "small" ? "auto-roster-role--small" : "auto-roster-role--big";
        return `<tr class="auto-roster-row" data-agent="${esc(agent.name)}">
          <td class="auto-roster-check"><input type="checkbox" name="cohort-include" value="${esc(agent.name)}" ${included ? "checked" : ""} aria-label="Include ${esc(agent.name)} in cohort"></td>
          <td class="auto-roster-name">${esc(agent.name)}<span class="auto-roster-role ${roleClass}">${esc(agent.role)}</span></td>
          <td class="auto-roster-model">${esc(agent.model || "—")}</td>
          <td class="auto-roster-priority">
            <input type="range" name="cohort-priority" min="${PRIORITY_MIN}" max="${PRIORITY_MAX}" step="1" value="${priority}" data-agent="${esc(agent.name)}" aria-label="Priority for ${esc(agent.name)}" oninput="this.nextElementSibling.value=this.value">
            <output class="auto-roster-priority-value">${priority}</output>
          </td>
          <td class="auto-roster-exec"><label class="auto-roster-exec-label"><input type="checkbox" name="cohort-exec" value="${esc(agent.name)}" ${execOnly ? "checked" : ""} aria-label="Restrict ${esc(agent.name)} to overflow only"><span>overflow only</span></label></td>
        </tr>`;
      }).join("")
    : `<tr class="auto-roster-empty"><td colspan="5">No agents configured. Add models in <button type="button" class="auto-roster-link" data-action="providers" data-return="auto-settings">Providers…</button> first.</td></tr>`;

  simpleModal(
    "Auto Settings",
    "Auto mode routes each message to the best-fitting brain. Curate the cohort and pick the engine below.",
    `<form class="form-stack auto-settings" data-form="auto-settings">
      <fieldset class="auto-fieldset">
        <legend>Engine</legend>
        <label>Routing strategy<select name="engine" data-action="auto-engine-change">${engineOptionsHtml}</select></label>
        <p class="auto-engine-desc" data-auto-engine-desc>${esc(engineDesc)}</p>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Router</legend>
        <label>Router model<select name="router_model">${routerOptionsHtml}</select></label>
        <p class="auto-help">The brain that classifies each message when the engine is "Router model". Defaults to the first small brain. Picking a dedicated cheap model here is the "third provider" path.</p>
        <label>Cohort label (optional)<input name="cohort_label" type="text" value="${esc(cohortLabel)}" placeholder="e.g. My team"></label>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Cohort</legend>
        <p class="auto-help">Checked brains are eligible for routing. Priority biases the router toward (or away from) a brain; "overflow only" means it runs only when nothing else fits. An empty cohort means <em>all</em> configured brains — every row is checked by default.</p>
        <table class="auto-roster" aria-label="Router cohort">
          <thead><tr><th scope="col"></th><th scope="col">Brain</th><th scope="col">Model</th><th scope="col">Priority</th><th scope="col">Role</th></tr></thead>
          <tbody>${rosterRowsHtml}</tbody>
        </table>
      </fieldset>
      <fieldset class="auto-fieldset">
        <legend>Behavior</legend>
        <label class="auto-toggle"><input type="checkbox" name="prefer_local" ${preferLocal ? "checked" : ""}><span>Prefer local brains when scores tie</span></label>
        <label class="auto-toggle"><input type="checkbox" name="enabled" ${enabled ? "checked" : ""}><span>Enable Auto mode</span></label>
        <label>Max message chars (truncates long messages before routing)<input name="max_message_chars" type="number" min="256" step="256" value="${maxChars}" required></label>
      </fieldset>
      <button class="primary" type="submit">Save</button>
    </form>`,
    { back },
  );
}

