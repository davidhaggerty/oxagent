// The composer's control surface: attach button, permission pill, model
// picker, and thinking picker — the -pattern footer where model,
// thinking, and permission live IN the composer instead of the header.
//
// Pure HTML-string builders over state, diffed by morphdom like every render
// module. Popovers are `<details class="composer-menu">` elements whose open
// state survives streaming re-renders through the same detailsOpenAttr
// technique the temperature pill uses (morphdom preserves the attribute the
// browser toggles). Menu items are plain buttons carrying data-action, so the
// delegated click handlers in actions/composer.js own every write.

import {
  state,
  esc,
  providers,
  effectiveAgentId,
  selectedSession,
  endpointLabel,
  getFullAccess,
  profileLabel,
  modelFavoriteIds,
  isModelFavorite,
} from "../state.js";
import { brainMark, detailsOpenAttr } from "./_internal.js";
import { icon } from "../lib/icons.js";
import { voiceButtonHtml, voicePolishEnabled } from "../voice.js";

/// Group the configured profiles under their endpoint label (shared
/// connection's display name, else the base URL host) — extracted from the
/// header select's agentOptions so the composer popover and any future
/// surface consume the same grouping instead of re-deriving it.
export function endpointGroups() {
  const connections = state.providerConfig?.connections || [];
  const groups = [];
  const index = new Map();
  for (const profile of providers()) {
    const endpoint = endpointLabel(profile, connections);
    // A group is EITHER a connection the operator can add models to, or a
    // one-off model carrying its own key — the two the providers surface
    // settled on (cycles 6–8). The picker groups by address, so without the
    // kind a connection's NAME sat beside a one-off's HOST and the list could
    // not answer "can I reuse this connection?".
    const kind = profile.connection ? "connection" : "one-off";
    const key = `${kind}:${endpoint}`;
    if (!index.has(key)) {
      const group = { endpoint, kind, profiles: [] };
      index.set(key, group);
      groups.push(group);
    }
    index.get(key).profiles.push(profile);
  }
  return groups;
}

/// The profile the picker currently points at, or `null` for Default (no
/// pin) — the popover rows and the worker tag read from this.
function currentProfile() {
  const selected = pinnedAgentId();
  if (!selected) return null;
  return providers().find((p) => (p.agent_id || p.id) === selected) || null;
}

/// The session's EXPLICIT pin — not the effective `effectiveAgentId()`
/// resolution (configured default → the fleet's pick → the first profile).
/// The picker's SELECTION reads from this: the Default row is the un-pin
/// choice, and it stays selected however the gateway would resolve the
/// thread.
function pinnedAgentId() {
  return selectedSession()?.agent_id || "";
}

/// The profile the gateway will actually run for this thread: the explicit
/// pin when there is one, else the gateway's default-chain resolution
/// (configured default profile → the fleet's pick → the first profile),
/// which `effectiveAgentId` implements. There is no last-used step: the
/// send carries only the pin, and localStorage is invisible to the server.
function effectiveProfile() {
  const id = effectiveAgentId();
  if (!id) return null;
  return providers().find((p) => (p.agent_id || p.id) === id) || null;
}

/// Display name of the picker's current selection.
///
/// An unpinned thread names the model that will run rather than the word
/// "Default": this chip answers "which brain is answering", and "Default"
/// answered none of that. The chip's title still says the gateway is
/// resolving, and the popover keeps its Default row as the un-pin item — the
/// pin semantics are unchanged, only the wording.
function modelPickerLabel() {
  return (
    profileLabel(currentProfile()) ||
    profileLabel(effectiveProfile()) ||
    "Default"
  );
}

/// The live failover mirror for a session: `{ requested_agent, selected_agent }`
/// while a run's dispatch walked past the pinned agent onto a fallback, else
/// null. The picker names the agent actually serving the turn so the pin is
/// never read as the brain answering (cleared at the run's terminal by the
/// streaming reducer).
function failoverServing(sessionId) {
  return state.servingAgent?.[sessionId] || null;
}

/// Display name of a profile id, falling back to the raw id when it is not
/// (yet) a configured profile.
function agentDisplayName(agentId) {
  if (!agentId) return "";
  return profileLabel(providers().find((p) => (p.agent_id || p.id) === agentId)) || agentId;
}

/// The profile's per-run turn ceiling, or "" when it states none. The form
/// names this limit "Run length (turns)"; the picker uses the same word so the
/// operator never translates between them. Reported, never invented — and a
/// zero ceiling is reported as the opt-out it is, because printing no badge
/// there would make "no turn limit" indistinguishable from "never configured".
function turnCeilingPhrase(profile) {
  const turns = Number(profile?.max_iterations);
  if (!Number.isFinite(turns) || turns < 0) return "";
  if (turns === 0) return "no limit";
  return `${esc(turns)} turns`;
}

/// The same number as a row badge, beside the profile name.
function turnCeilingBadge(profile) {
  const phrase = turnCeilingPhrase(profile);
  return phrase ? `<span class="composer-menu-badge">${phrase}</span>` : "";
}

/// The model picker: a menu button (current model + chevron) opening a
/// searchable popover of profiles. The leading section is Favorites — rows
/// the operator pinned (star button on each row), copied to the top in pin
/// order — then one collapsible sub-menu per provider (each endpoint's
/// profiles, then each connection's detected models), then the trailing
/// Default item (it clears the pinned agent — it is not a model). Each profile
/// row carries a
/// `worker` tag when its role is "small" (workers receive delegated tasks;
/// the role itself is managed in the Workers screen) and a check on the
/// current selection.
///
/// Auto routing deliberately has no row here: the one-shot arm belongs to the
/// `/auto-pick-model-for-turn` slash command (an `oxagent.route_next` session
/// flag the gateway's send paths consume), so the picker only ever answers
/// "which model is pinned" and never competes with the router for the chip.
export function modelPicker(sessionId, { inputDisabled = false } = {}) {
  const sessionExists = !!state.selectedSessionId;
  const swarmRunning = sessionExists && isSwarmSessionRunning();
  const disabled = !sessionExists || inputDisabled;
  const selection = pinnedAgentId();
  // An archived profile is a model the operator retired: it is not OFFERED, so
  // it never appears as a choice here. The one exception is the thread's own
  // pin — if this thread already runs on it, the row stays (wearing an
  // `archived` badge) so the operator can see what is answering and move off
  // it. Archiving hides a model from offers; it never hides one in use.
  const offered = (profile) => (!profile.archived && profile.api_mode !== "disabled") || (profile.agent_id || profile.id || "") === selection;
  const groups = endpointGroups()
    .map((group) => ({ ...group, profiles: group.profiles.filter(offered) }))
    .filter((group) => group.profiles.length > 0);
  const profiles = groups.flatMap((g) => g.profiles);

  // A collapsible provider section: the summary is the header row (chevron,
  // endpoint name, kind badge, model count) and the rows fold under it. The
  // stable data-details-key rides detailsOpenAttr, so patch()'s intent book
  // keeps the operator's open/collapsed choice across streaming re-renders
  // the same way it keeps the popover's own open state.
  const providerSection = ({ detailsKey, endpoint, kindBadge, rows }) => `<details class="composer-menu-group composer-menu-provider"${detailsOpenAttr(detailsKey, true)}>
      <summary class="composer-menu-group-label" title="Collapse or expand ${esc(endpoint)}">
        <span class="composer-menu-group-chevron" aria-hidden="true">${icon("chevron-down")}</span>
        <span class="composer-menu-group-name">${esc(endpoint)}</span>
        <span class="composer-menu-item-badges"><span class="composer-menu-badge">${esc(kindBadge)}</span><span class="composer-menu-badge">${rows.length}</span></span>
      </summary>
      ${rows.join("")}
    </details>`;

  // One model row: the pick button plus the favorite pin. `id` is the row
  // identity the favorites list stores — a profile id, or
  // `<connection>::<model>` for a detected pin. The pin is a SIBLING button,
  // never a nested one (nested buttons are invalid HTML), and it toggles the
  // localStorage-backed list (state/model-favorites.js) whose section
  // renders at the top of the popover.
  const modelRow = ({ id, name, isCurrent, badges = "", title }) => {
    const fav = isModelFavorite(id);
    return `<div class="composer-menu-row">
      <button type="button" class="composer-menu-item${isCurrent ? " is-selected" : ""}" data-action="composer-select-agent" data-agent="${esc(id)}" role="option" aria-selected="${isCurrent}" title="${esc(title)}">
        <span class="composer-menu-item-name">${esc(name)}</span>${badges ? `<span class="composer-menu-item-badges">${badges}</span>` : ""}
        ${isCurrent ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
      </button>
      <button type="button" class="composer-menu-fav${fav ? " is-fav" : ""}" data-action="composer-toggle-favorite" data-agent="${esc(id)}" aria-pressed="${fav}" aria-label="${fav ? "Remove" : "Pin"} ${esc(name)} ${fav ? "from favorites" : "to favorites"}" title="${fav ? "Remove from favorites" : "Pin to top"}">${icon(fav ? "pin-filled" : "pin")}</button>
    </div>`;
  };

  // A saved profile's row. Badges sit OUTSIDE the ellipsizing span so a long
  // name can't clip them. The turn ceiling rides here too: a run that stops
  // on the limit says so only AFTER it happened, so the number belongs where
  // the model is chosen ("will this stop again?" is answerable before it
  // does).
  const profileRow = (profile) => {
    const id = profile.agent_id || profile.id || "";
    const name = profileLabel(profile) || id;
    const badges = [
      profile.is_default ? `<span class="composer-menu-badge">default</span>` : "",
      profile.role === "small" ? `<span class="composer-menu-badge">worker</span>` : "",
      // Only a pinned-to-it thread ever sees this badge (archived models are
      // otherwise absent): the model still runs here, it just will not be
      // offered for anything new.
      profile.api_mode === "disabled" ? `<span class="composer-menu-badge">disabled</span>` : "",
      profile.archived ? `<span class="composer-menu-badge">archived</span>` : "",
      turnCeilingBadge(profile),
    ].join("");
    return modelRow({
      id,
      name,
      isCurrent: selection === id,
      badges,
      title: `Use ${name} for this thread`,
    });
  };

  const profileRowById = new Map();
  for (const group of groups) {
    for (const profile of group.profiles) {
      profileRowById.set(profile.agent_id || profile.id || "", profileRow(profile));
    }
  }

  // One-click model pins. A model the operator detected on a connection but
  // never saved as a profile is offered as `<connection>::<model>` — the
  // same `composer-select-agent` action with a pin-shaped data-agent, so the
  // delegated handler pins it unchanged (the gateway builds the pin on
  // demand). Each connection's detected list is its own collapsible section.
  const connections = state.providerConfig?.connections || [];
  const discoveredByConnection = state.discoveredByConnection || {};
  const pinRowsById = new Map();
  const pinSections = [];
  for (const [connectionId, modelIds] of Object.entries(discoveredByConnection)) {
    if (!Array.isArray(modelIds) || !modelIds.length) continue;
    // A connection deleted since the discovery is not offered; its pin would
    // fail to resolve, and the composer lists no dead rows.
    const connection = connections.find((item) => item.id === connectionId);
    if (!connection || connection.api_mode === "disabled") continue;
    const rows = [];
    for (const model of modelIds) {
      const pin = `${connectionId}::${model}`;
      const row = modelRow({
        id: pin,
        name: model,
        isCurrent: selection === pin,
        title: `Use ${model} on ${connection.display_name || connectionId} without saving a profile`,
      });
      rows.push(row);
      pinRowsById.set(pin, row);
    }
    pinSections.push(
      providerSection({
        detailsKey: `model-pins:${connectionId}`,
        endpoint: connection.display_name || connectionId,
        kindBadge: "detected",
        rows,
      }),
    );
  }

  // The Favorites section: a copy of each pinned row at the very top, in
  // favorites order (newest first). It is a VIEW over what exists — an id
  // whose profile or connection vanished leaves the section silently (the
  // stored id stays, so re-adding the profile restores the pin).
  const favoriteRows = [];
  for (const favId of modelFavoriteIds()) {
    const row = profileRowById.get(favId) || pinRowsById.get(favId);
    if (row) favoriteRows.push(row);
  }
  const favoritesSection = favoriteRows.length
    ? `<div class="composer-menu-group composer-menu-group--favorites">
        <div class="composer-menu-group-label">
          <span class="composer-menu-group-name">Favorites</span>
          <span class="composer-menu-item-badges"><span class="composer-menu-badge">${favoriteRows.length}</span></span>
        </div>
        ${favoriteRows.join("")}
      </div>`
    : "";

  // Every group renders as a collapsible section — including a lone
  // provider, which folds the whole list behind one header the way a
  // multi-provider setup folds each. The old flat-list special case is gone:
  // per-provider sub-menus are the surface now.
  const sectionsHtml = `${groups
    .map((group) =>
      providerSection({
        detailsKey: `model-group:${group.kind}:${group.endpoint}`,
        endpoint: group.endpoint,
        kindBadge: group.kind,
        rows: group.profiles.map((p) => profileRowById.get(p.agent_id || p.id || "")),
      }),
    )
    .join("")}${pinSections.join("")}`;
  const hasModels = groups.length > 0 || pinSections.length > 0;

  // The un-pinned choice stays a trailing item: it clears the pinned agent so
  // the gateway's default-agent resolution takes over. The row NAMES the model
  // the gateway will land on, so the operator can see what un-pinning costs
  // before they un-pin.
  const resolvedName = profileLabel(effectiveProfile());
  const defaultItem = `<div class="composer-menu-row">
    <button type="button" class="composer-menu-item${selection === "" ? " is-selected" : ""}" data-action="composer-select-agent" data-agent="" role="option" aria-selected="${selection === ""}" title="Stop pinning — the gateway resolves this thread's model itself">
      <span class="composer-menu-name">Default${resolvedName ? ` — ${esc(resolvedName)}` : " (gateway resolution)"}</span>
      ${selection === "" ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
    </button>
  </div>`;

  // The exit. The picker lists CONFIGURED profiles and nothing else, so an
  // operator whose model is not yet a profile has no way onward from here. One
  // trailing item carries them to the surface that can create connections and
  // models, reusing the app-wide `providers` action so it opens the identical
  // modal every other entry point opens. It is an EXIT, not a choice: no
  // `role="option"`, so it never reads as a row the popover could pick.
  const manageItem = `<div class="composer-menu-row composer-menu-row--exit">
    <button type="button" class="composer-menu-item" data-action="providers" title="Add or edit connections and models">
      <span class="composer-menu-name">Manage connections &amp; models…</span>
      ${icon("arrow-right")}
    </button>
  </div>`;

  // A profile display name is operator-chosen and unbounded; the summary
  // ellipsizes it (CSS max-width) with the full text on the hover title, so a
  // long name can't widen the footer until it wraps and strands Send.
  const label = modelPickerLabel();
  // The running brain's role rides the summary: a worker-marked planner is
  // readable without opening the popover (the Workers screen nudges too).
  // An unpinned thread reads the EFFECTIVE profile, so the mark still names
  // the brain that will answer.
  const current = currentProfile() || effectiveProfile();
  const roleWord = current?.role === "small" ? " — worker" : "";
  // The pinned model's ceiling rides the title: the stop the operator meets
  // later names a number, and the number is knowable here, before the run.
  const ceilingWord = turnCeilingPhrase(current) ? ` — ${turnCeilingPhrase(current)}` : "";
  // An unpinned thread's chip shows a concrete model, so the title has to say
  // WHERE it came from — otherwise the chip reads as a pin the operator never
  // made, which is exactly the picker/selection contradiction this surface
  // must never create.
  const sourceWord = currentProfile() ? "" : " — the gateway's pick, not pinned";
  // While a run is failing over, the picker names the agent actually serving
  // the turn beside the pin — the pin stays the selection (indicator only),
  // but a chip marks the divergence and the title spells it out, so the pin is
  // never read as the brain answering.
  const serving = failoverServing(sessionId);
  const servingName = serving ? agentDisplayName(serving.selected_agent) : "";
  const failoverWord = serving ? ` — failover active, serving ${servingName}` : "";
  const titleModel = `Model for this session: ${label}${roleWord}${sourceWord}${ceilingWord}${failoverWord}`;
  const failoverChip = serving
    ? `<span class="composer-menu-badge composer-menu-failover" title="Failover active — pinned ${esc(label)}, serving ${esc(servingName)}">${esc(servingName)} ⚠</span>`
    : "";
  return `<details class="composer-menu model-picker" ${detailsOpenAttr("model-picker")}${disabled ? ' data-disabled="true"' : ""}>
    <summary role="button"${disabled ? ' aria-disabled="true"' : ""} aria-label="${esc(titleModel)}${disabled ? " (select a thread first)" : ""}" title="${esc(titleModel)}${disabled ? " (select a thread first)" : ""}">${current ? brainMark(current.role) : ""}<span class="model-picker-name">${esc(label)}</span>${failoverChip}${icon("chevron-down")}</summary>
    <div class="composer-menu-popover" role="listbox" aria-label="Pick a model">
      <input type="text" class="composer-menu-filter" data-input="composer-filter" placeholder="Filter models…" aria-label="Filter models">
      <div class="composer-menu-list">${hasModels ? favoritesSection : ""}${hasModels ? sectionsHtml : `<div class="composer-menu-empty">No model profiles configured.</div>`}${defaultItem}${manageItem}</div>
    </div>
  </details>`;
}

/// Whether a swarm run is live on the selected session — the model picker
/// disables while the Big Brain runs (the header select's gate).
function isSwarmSessionRunning() {
  return state.swarm?.[state.selectedSessionId]?.active === true;
}

/// The thinking picker. Shape follows the selected profile's resolved control
/// (from the provider-config payload): `effort` shows the profile's
/// wire-accepted level list (`thinking_levels` — GLM-5.3 offers Low/High/Max,
/// OpenAI-style offers Off–High, Minimal under an Advanced divider),
/// `toggle`/`model_pair` collapse to Off/On (the
/// pair caption names both sibling models), and `none` — an endpoint whose
/// thinking dialect detection can't know — renders a disabled stub that names
/// the escape hatch instead of vanishing (a silent absence reads as a missing
/// feature, and the pin lives in a settings pane this surface can't point at
/// from anywhere else). The summary always names the level that will run: the
/// session override, the profile's knob, or the endpoint's own default
/// (`thinking_default`). Writes PATCH /sessions/:id/reasoning-effort; toggle
/// "On" writes `medium`, which reads back as On. Hidden without a session
/// (nothing to override onto).
///
/// Unlike the picker's selection, this reads the EFFECTIVE agent
/// (`effectiveAgentId()` — session pin → configured default → first): the
/// gateway runs that same chain for the next turn, so the thinking control
/// tracks the brain that will actually run.
function currentAgentId() {
  return effectiveAgentId() || "";
}

export function thinkingPicker(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  // No pinned profile → the effective brain is the server's default-chain
  // resolution, which this surface can't see; hidden rather than guessed.
  if (!currentAgentId()) return "";
  const shape = selectedProfileThinkingControl();
  if (shape === "none") {
    return `<details class="composer-menu thinking-picker is-unavailable" ${detailsOpenAttr("thinking-picker")}>
      <summary role="button" aria-label="Thinking: not configurable for this endpoint" title="This endpoint's thinking dialect isn't known, so no thinking keys are emitted. Pin a style in Settings to enable level choice.">${icon("brain")} <span class="model-picker-name">N/A</span>${icon("chevron-down")}</summary>
      <div class="composer-menu-popover" role="menu" aria-label="Thinking level unavailable">
        <div class="composer-menu-caption">This endpoint's thinking dialect isn't known — no thinking keys are emitted and no level can be chosen here. Declare one in Settings → provider profile → Thinking style, and the level picker appears.</div>
      </div>
    </details>`;
  }
  const entry = state.reasoningOverrides?.[id] ?? {};
  const override = entry?.value ?? null;
  const profileDefault = selectedProfileReasoningEffort();
  // The level the endpoint runs on its own when nothing is pinned: the
  // payload's `thinking_default`, a vendor fact per thinking dialect (GLM-5.3
  // max, DeepSeek high), null where no vendor documents one
  // (the per-model OpenAI-style and OpenRouter defaults).
  const endpointDefault = selectedProfileThinkingDefault();
  // Session override > profile knob > the endpoint's own level. The last term
  // is what the request actually does with no key emitted, so the chip can
  // name a level instead of a mood — and where it is unknown the chip names
  // the model rather than claiming one.
  const requested = override ?? profileDefault ?? endpointDefault ?? null;
  const profile = providers().find((p) => (p.agent_id || p.id) === currentAgentId());
  const levels = selectedProfileThinkingLevels();
  // Mirror Responses emission without rewriting the pin on a model switch.
  const mapped = profile?.thinking_style === "responses_effort"
    && levels.includes("max") && levels.includes("low")
    && (requested === "minimal" || (requested === "off" && !levels.includes("off")));
  const effective = mapped ? "low" : requested;
  const isOverridden = override !== null && override !== undefined;
  const sourceLabel = isOverridden
    ? `<span class="ctx-source is-override">overridden</span>`
    : profileDefault
      ? `<span class="ctx-source is-default">default: ${esc(effortLabel(profileDefault, shape))}</span>`
      : endpointDefault
        ? `<span class="ctx-source is-default">endpoint default: ${esc(effortLabel(endpointDefault, shape))}</span>`
        : `<span class="ctx-source is-default">endpoint default: the model's own</span>`;
  const resetBtn = isOverridden
    ? `<button type="button" class="link" data-action="reset-reasoning-effort">Reset</button>`
    : "";

  let items = "";
  if (shape === "toggle" || shape === "model_pair") {
    const on = effective == null ? null : effective !== "off";
    items = `
      ${menuItem("thinking-toggle", "Off", on === false, "off")}
      ${menuItem("thinking-toggle", "On", on === true, "medium")}`;
  } else {
    // The wire-accepted levels straight from the provider-config payload, in
    // display order — never a hardcoded list, so a GLM-5.3 profile offers
    // exactly Low/High/Max (no Off: that API cannot disable reasoning) and an
    // OpenAI-style profile never offers the max tier its wire rejects.
    // Minimal stays tucked under the Advanced divider wherever it exists.
    items = levels
      .filter((value) => value !== "minimal")
      .map((value) => menuItem("thinking-level", effortLabel(value, shape), effective === value, value))
      .join("");
    if (levels.includes("minimal")) {
      items += `<div class="composer-menu-group"><div class="composer-menu-group-label">Advanced</div>${menuItem("thinking-level", "Minimal", effective === "minimal", "minimal")}</div>`;
    }
  }

  const caption = mapped
    ? `<div class="composer-menu-caption">${effortLabel(requested, shape)} is unavailable on this model. Using Low.</div>`
    : shape === "model_pair"
      ? `<div class="composer-menu-caption">On → deepseek-reasoner · Off → deepseek-chat. Changing the model resets the provider's prompt cache.</div>`
      : "";
  // The chip always names the level that will run: the override, the profile's
  // knob, or — when nothing is pinned — the endpoint's own default. Only the
  // dialects whose default the harness cannot know fall back to naming the
  // actor ("the model's own"), which is a fact about who decides rather than a
  // guess at what they will decide; the footer carries the provenance either
  // way ("overridden" / "default: High" / "endpoint default: Max").
  const label = effective == null ? "Model's own" : effortLabel(effective, shape);
  const summaryTitle = effective == null
    ? "Thinking: the model's own level — nothing pinned here, and this endpoint publishes no default"
    : override != null || profileDefault != null
      ? `Thinking: ${label}`
      : `Thinking: ${label} — the endpoint's own default, nothing pinned here`;

  return `<details class="composer-menu thinking-picker" ${detailsOpenAttr("thinking-picker")}>
    <summary role="button" aria-label="${esc(summaryTitle)}" title="${esc(summaryTitle)} — applies to the next message">${icon("brain")} ${esc(label)}${icon("chevron-down")}</summary>
    <div class="composer-menu-popover" role="menu" aria-label="Thinking level">
      <div class="composer-menu-list">${items}</div>
      ${caption}
      <div class="composer-menu-footer">
        <span class="setting-source">${sourceLabel}</span>
        ${resetBtn}
        <span class="composer-menu-note">applies to the next message</span>
      </div>
    </div>
  </details>`;
}

function menuItem(kind, label, selected, value) {
  return `<button type="button" class="composer-menu-item${selected ? " is-selected" : ""}" data-action="set-reasoning-effort" data-value="${esc(value)}" role="menuitemradio" aria-checked="${selected}">
    <span class="composer-menu-name">${esc(label)}</span>
    ${selected ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
  </button>`;
}

/// "On"/"Off" for toggle-shaped providers, the level name otherwise; an
/// unrecognized level reads Unset rather than masquerading as Off.
function effortLabel(value, shape) {
  if (shape === "toggle" || shape === "model_pair") return value === "off" ? "Off" : "On";
  const names = { off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", max: "Max" };
  return names[value] || "Unset";
}

/// The selected profile's wire-accepted effort levels, straight from the
/// provider-config payload (`thinking_levels`, display order) — the rows the
/// picker renders. Toggle/pair shapes carry none and never reach the level
/// branch; an effort shape without the field renders no rows (the bundled
/// gateway always ships it, so that state is a contract break, not a default).
function selectedProfileThinkingLevels() {
  const id = currentAgentId();
  if (!id) return [];
  const profile = providers().find((p) => (p.agent_id || p.id) === id);
  const levels = profile?.thinking_levels;
  return Array.isArray(levels) ? levels : [];
}

/// The resolved control shape of the currently selected profile ("none" when
/// no profile is pinned or nothing matches — the picker hides rather than
/// guess).
function selectedProfileThinkingControl() {
  const id = currentAgentId();
  if (!id) return "none";
  const profile = providers().find((p) => (p.agent_id || p.id) === id);
  return profile?.thinking_control || "none";
}

/// The selected profile's configured reasoning effort (the default the
/// session override shadows), already resolved through its connection.
function selectedProfileReasoningEffort() {
  const id = currentAgentId();
  if (!id) return null;
  const profile = providers().find((p) => (p.agent_id || p.id) === id);
  return profile?.reasoning_effort ?? null;
}

/// The level this endpoint applies when no level is pinned here or on the
/// session (`thinking_default` from the provider-config payload) — the gateway
/// resolves it per thinking dialect, so a surface never guesses one. Null
/// where no vendor documents a default for that dialect.
function selectedProfileThinkingDefault() {
  const id = currentAgentId();
  if (!id) return null;
  const profile = providers().find((p) => (p.agent_id || p.id) === id);
  return profile?.thinking_default ?? null;
}

/// The permission pill (bottom-right cluster): the session's permission
/// posture as one icon affordance — a shield whose ink carries the effective
/// rung (muted Ask, accent Workspace, gold YOLO, red Full Access) + chevron;
/// the aria-label and hover title carry the name. Menu rungs (Ask /
/// Workspace / YOLO) write the existing approval-policy route; the fourth
/// state, Full Access, is the COMPOSED posture (unattended + full-access):
/// when active, the pill turns red (`perm-pill--full`) and the menu marks it
/// selected — clicking it again opens the consent modal, whose disable path
/// is the way down. Rungs chosen while Full Access is active step DOWN out of
/// it (both dials clear, then the rung stamps). Inactive, "Full Access…"
/// opens the consent modal and never writes by itself.
export function permissionPill(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const entry = id ? state.approvalPolicies?.[id] : null;
  const effective = entry?.value ?? entry?.default ?? "prompt";
  const full = id ? getFullAccess(id) : false;
  const defs = [
    { value: "prompt", label: "Ask", desc: "Reads run; writes and shell commands pause for approval.", cls: "is-ask" },
    { value: "workspace", label: "Workspace", desc: "Reads and workspace writes run; shell commands pause for approval.", cls: "is-workspace" },
    { value: "unattended", label: "YOLO", desc: "Everything runs automatically (landing commits still stop at the land gate).", cls: "is-yolo" },
  ];
  const current = full
    ? { label: "Full Access", desc: "Full Access is active — commands run unsandboxed without asking; landing commits (git commit/push/tag) still stop at the land gate. Click to review or disable." }
    : defs.find((d) => d.value === effective) ?? { label: effective, desc: "What this session may do without asking." };
  // The summary's shield carries the rung's ink at a glance (the dot stays in
  // the menu rows, where it has a label beside it).
  const shieldCls = full ? "is-full" : defs.find((d) => d.value === effective)?.cls ?? "is-ask";
  const items = defs
    .map(
      (d) => `<button type="button" class="composer-menu-item${!full && d.value === effective ? " is-selected" : ""}" data-action="set-approval-policy-pill" data-policy="${esc(d.value)}" role="menuitemradio" aria-checked="${!full && d.value === effective}" title="${esc(d.desc)}">
      <span class="perm-dot ${d.cls}"></span>
      <span class="composer-menu-name">${esc(d.label)}</span>
      ${!full && d.value === effective ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
    </button>`,
    )
    .join("");
  const fullTitle = full
    ? current.desc
    : "Compose YOLO + unsandboxed host execution into one mode; landing commits still stop at the land gate — opens the consent gate.";
  const fullItem = `<button type="button" class="composer-menu-item perm-full-access${full ? " is-selected" : ""}" data-action="full-access" role="menuitemradio" aria-checked="${full}" title="${esc(fullTitle)}">
      <span class="perm-dot is-full"></span>
      <span class="composer-menu-name">Full Access${full ? "" : "…"}</span>
      ${full ? `<span class="composer-menu-check">${icon("check")}</span>` : ""}
    </button>`;
  const disabled = !id;
  return `<details class="composer-menu perm-pill${full ? " perm-pill--full" : ""}" ${detailsOpenAttr("perm-pill")}${disabled ? ' data-disabled="true"' : ""}>
    <summary role="button"${disabled ? ' aria-disabled="true"' : ""} aria-label="Permissions: ${esc(current.label)}" title="${esc(current.desc)}"><span class="perm-shield ${shieldCls}">${icon("shield")}</span>${icon("chevron-down")}</summary>
    <div class="composer-menu-popover" role="menu" aria-label="Permission mode">
      <div class="composer-menu-list">${items}</div>
      <div class="composer-menu-separator" role="separator"></div>
      ${fullItem}
    </div>
  </details>`;
}

/// The `+` attach button (icon form of the old "Attach…" button; same action
/// and aria-label, so the drag-drop and attachment plumbing is untouched).
export function attachButton({ inputDisabled = false } = {}) {
  return `<button type="button" class="composer-attach icon" data-action="attach-files" ${inputDisabled ? "disabled" : ""} aria-label="Attach files" title="Attach files">${icon("plus")}</button>`;
}

/// The voice-dictation mic — the same icon-button pattern as attach. The HTML
/// comes from the voice service (it reads the live phase), which also owns the
/// web-mode gate: the browser build renders nothing here.
export function voiceButton({ inputDisabled = false } = {}) {
  return voiceButtonHtml({ inputDisabled });
}

/// The textarea placeholder while a compose mode owns the draft — the command
/// itself is already written into the draft (so the mirror draws it inline with
/// its glyph); this names what the rest of the text will become.
const COMPOSE_PLACEHOLDERS = {
  goal: "Describe the session goal — enter pins it; the agent sees it every turn",
  plan: "on or off — enter toggles plan mode",
  model: "Agent name to pin — enter applies it; bare enter lists agents",
  skill: "Skill name and optional prompt — enter runs it",
  feedback: "Feedback note — enter records it (never sent to the model)",
  "benchmark-mode": "on or off — enter toggles bench mode",
  "auto-pick-model-for-turn": "off disarms — enter applies",
};

export function composePlaceholder(mode, label = null) {
  if (label) return `Prompt for ${label} — enter runs the skill (or send it bare)`;
  return COMPOSE_PLACEHOLDERS[mode] || `Type the /${mode} argument — enter sends it`;
}

/// The composer's "⋯" overflow pill: the idle power controls that don't earn
/// a footer button of their own — prompt drafts, voice polish, the session
/// temperature slider, and the loop posture line. One popover, zero footer
/// footprint (the one-row-footer rule); Autonomous has its own footer pill.
export function composerOverflowPill(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  return `<details class="composer-menu composer-overflow" ${detailsOpenAttr("composer-overflow")}>
    <summary role="button" aria-label="More composer controls" title="Drafts · voice polish · temperature · posture">${icon("more-horizontal")}</summary>
    <div class="composer-menu-popover" role="menu" aria-label="More composer controls">
      <div class="composer-menu-list">
        <button type="button" class="composer-menu-item" data-action="prompt-drafts" role="menuitem" title="Browse, save, and recall prompt drafts (or type # in the composer)">
          <span class="composer-menu-name">Prompt drafts…</span>
        </button>
      </div>
      ${voicePolishOverflowRow()}
      ${overflowTemperatureRow(id)}
      ${postureOverflowRow(id)}
    </div>
  </details>`;
}

/// The temperature control as an overflow row — the same slider, readout,
/// source line, and Reset the old footer pill owned, writing the same
/// `set-temperature-pill` / `reset-temperature-pill` actions.
function overflowTemperatureRow(sessionId) {
  const entry = state.temperatureOverrides?.[sessionId] ?? {};
  const override = entry?.value ?? null;
  const deflt = entry?.default;
  const effective = override ?? deflt ?? 0;
  const isOverridden = override !== null && override !== undefined;
  const sourceLabel = isOverridden
    ? `<span class="ctx-source is-override">overridden</span>`
    : `<span class="ctx-source is-default">default${deflt !== null && deflt !== undefined ? `: ${deflt}` : ""}</span>`;
  const resetBtn = isOverridden
    ? `<button type="button" class="link" data-action="reset-temperature-pill">Reset</button>`
    : "";
  return `<div class="composer-menu-separator" role="separator"></div>
  <div class="composer-overflow-temp">
    <div class="composer-overflow-heading">Session</div>
    <div class="composer-overflow-temp-row">
      <span class="composer-menu-name">Temp ${esc(overflowTempLabel(effective))}</span>
      <input type="range" min="0" max="2" step="0.1" value="${esc(overflowTempLabel(effective))}" data-action="set-temperature-pill" aria-label="Temperature">
    </div>
    <div class="composer-overflow-temp-meta"><span class="setting-source">${sourceLabel}</span>${resetBtn}</div>
  </div>`;
}

/// Temperature display: one decimal (0 → "0", 0.7 → "0.7") — avoids float
/// sprawl like 0.30000000000000004 from slider steps.
function overflowTempLabel(value) {
  const n = Number(value);
  return Number.isFinite(n) ? String(Math.round(n * 10) / 10) : "0";
}

/// The loop posture as an overflow line: which tier of completion nudges the
/// loop runs at. Same mirror + trusted-note as the old hint row; a mirror
/// that hasn't hydrated renders nothing rather than a guess.
function postureOverflowRow(sessionId) {
  const mirror = state.loopPostures?.[sessionId];
  if (!mirror) return "";
  const effective = mirror.value ?? mirror.default;
  const names = { handholding: "Handholding", balanced: "Balanced", trusted: "Trusted" };
  const label = names[effective] || effective;
  const note = effective === "trusted" ? " — the loop won't second-guess completion." : "";
  return `<p class="composer-overflow-posture">Posture: <strong>${esc(label)}</strong>${esc(note)}</p>`;
}

/// The polish switch: dictated text is rewritten into a clean prompt by the
/// fleet's default model before it lands. A client-side preference (no server
/// state), so the row reads localStorage at render time.
function voicePolishOverflowRow() {
  const on = voicePolishEnabled();
  return `<div class="composer-menu-separator" role="separator"></div>
  <div class="composer-overflow-row">
    <div class="composer-overflow-row-text">
      <span class="composer-overflow-row-title">Voice polish</span>
      <span class="composer-overflow-row-sub">On: dictated text is rewritten into a clean prompt by your default model before it lands — any failure falls back to the raw words. Off: the raw transcript lands as spoken.</span>
    </div>
    <button type="button" class="composer-overflow-switch${on ? " is-on" : ""}" role="switch" aria-checked="${on}" data-action="toggle-voice-polish" aria-label="Voice polish">${on ? "On" : "Off"}</button>
  </div>`;
}

/// The Autonomous composer control — one icon button that IS the toggle, with
/// the failover roster one hold deeper. A plain click flips the per-session
/// flag (the same `set-autonomous` PATCH the popover's switch writes, unattended
/// operation where the dispatch ladder reorders for provider health and a
/// tripped primary demotes — enabling it accepts the prompt-cache re-bill a
/// provider switch costs); holding the pointer, right-clicking, or pressing an
/// arrow key opens the roster popover instead (`lib/press-hold.js` owns that
/// gesture split). A mirror that hasn't hydrated renders nothing rather than a
/// guess.
///
/// Arming the toggle also arms the session work worker — the driver that
/// actually continues work — so an armed session with no plan to work is
/// *inert*: it will not launch anything until a goal exists and an item is
/// open. The `work` block the flag route carries is what lets the popover say
/// that outright, instead of leaving an operator watching an idle "autonomous"
/// thread and wondering why they have to press Continue.
export function autonomousPill(sessionId) {
  const mirror = state.autonomousModes?.[sessionId];
  if (!mirror) return "";
  const on = !!mirror.value;
  const title = `Autonomous mode: ${on ? "on" : "off"} — click to toggle · hold (or right-click) for the failover roster`;
  return `<details class="composer-menu autonomous-pill${on ? " is-on" : ""}" ${detailsOpenAttr("autonomous-pill")}>
    <summary role="button" data-press-hold data-action="set-autonomous" data-value="${on ? "false" : "true"}" aria-haspopup="menu" aria-label="Autonomous: ${on ? "on" : "off"}" title="${esc(title)}">${icon("orbit")}</summary>
    <div class="composer-menu-popover" role="menu" aria-label="Autonomous mode — failover roster">
      <div class="composer-overflow-row">
        <div class="composer-overflow-row-text">
          <span class="composer-overflow-row-title">Autonomous</span>
          <span class="composer-overflow-row-sub">Keeps working this session's plan; fails over to the roster when a provider drops.</span>
        </div>
        <button type="button" class="composer-overflow-switch${on ? " is-on" : ""}" role="switch" aria-checked="${on}" data-action="set-autonomous" data-value="${on ? "false" : "true"}" aria-label="Autonomous mode">${on ? "On" : "Off"}</button>
      </div>
      ${autonomousWorkNote(on, mirror.work)}
      ${autonomousRosterBlock(on, sessionId)}
    </div>
  </details>`;
}

/// Armed-but-inert, said plainly. The toggle means "keep going unattended",
/// and the driver it arms needs a plan to work: with no goal, or with nothing
/// open, it launches nothing. Rendered only once the mirror carries the facts
/// — never a guess.
function autonomousWorkNote(on, workFacts) {
  if (!on || !workFacts) return "";
  if (!workFacts.work_goal) {
    return `<p class="composer-overflow-hint">Armed — no plan to work yet, so nothing launches. Set one with <code>/goal</code> and the worker keeps going on its own.</p>`;
  }
  if (Number(workFacts.open_items) === 0) {
    return `<p class="composer-overflow-hint">Armed — the plan has nothing open, so the worker is idle.</p>`;
  }
  return `<p class="composer-overflow-hint">Working the plan — ${Number(workFacts.open_items)} item(s) open.</p>`;
}

/// The ordered failover-roster editor (armed only): wrapping chips in ladder
/// order, a filtered adder, and Clear. Ladder order is click order, so every
/// edit writes the whole list.
function autonomousRosterBlock(on, sessionId) {
  if (!on) return "";
  const rosterEntry = state.failoverRosters?.[sessionId];
  const roster = Array.isArray(rosterEntry?.value) ? rosterEntry.value : [];
  const providers = state.providerConfig?.providers ?? [];
  const available = providers.filter((p) => !roster.includes(p.agent_id));
  const chips = roster
    .map(
      (name, index) =>
        `<li class="composer-overflow-chip"><span class="composer-overflow-chip-name" title="${esc(name)}">${esc(name)}</span><button type="button" class="composer-overflow-chip-remove" data-action="remove-roster-entry" data-index="${index}" aria-label="Remove ${esc(name)} from the roster">×</button></li>`,
    )
    .join("");
  const clearBtn = roster.length
    ? `<button type="button" class="link" data-action="clear-roster">Clear</button>`
    : "";
  const adder = available.length
    ? `<select class="composer-overflow-select" data-action="add-roster-entry" data-input="select" aria-label="Add a profile to the failover roster">
        <option value="" selected>Add profile…</option>
        ${available
          .map(
            (p) =>
              `<option value="${esc(p.agent_id)}">${esc(p.display_name || p.agent_id)}</option>`,
          )
          .join("")}
      </select>`
    : "";
  return `<div class="composer-overflow-field">
      <div class="composer-overflow-field-head"><span class="composer-overflow-field-label">Roster</span>${clearBtn}</div>
      ${roster.length ? `<ul class="composer-overflow-chips">${chips}</ul>` : `<p class="composer-overflow-empty">Uses the profile's fallback chain.</p>`}
      ${adder}
    </div>`;
}
