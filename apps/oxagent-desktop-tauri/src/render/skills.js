// The Skills center tab: lists agent-skill packages discovered at bundled +
// user + workspace scopes, each with an enable/disable
// toggle and a scope badge. Shadowed copies (a same-named skill at a lower
// scope than the active one) render greyed with a note.

import { state, esc, empty } from "../state.js";
import { skillMenuItems, menuItemButton } from "./_internal.js";
import { skillHueToken } from "../lib/tool-style.js";
import { icon } from "../lib/icons.js";

export function skillsTab() {
  const skills = state.skills || [];
  // A catalog fetch failure must not masquerade as an empty directory.
  if (state.skillsError) {
    return `<div class="centered skills-scroll">
      <section class="benchmark-section">
        <div class="section-heading"><span>Agent Skills</span></div>
        <div class="empty">
          <p>Couldn't load the skill catalog.</p>
          <p class="muted">${esc(state.skillsError)}</p>
          <button type="button" class="ghost" data-action="retry-skills">Retry</button>
        </div>
      </section>
    </div>`;
  }
  const query = (state.skillsSearch || "").trim().toLowerCase();
  const visible = query
    ? skills.filter((s) =>
        `${s.name} ${s.description || ""} ${s.scope || ""}`.toLowerCase().includes(query))
    : skills;
  const cards = visible.map(skillCard).join("")
    || (query
      ? empty(`No skills match “${esc(state.skillsSearch)}”.`)
      : empty("No skill packages yet. Create one, import from another project, or re-enable a bundled/user skill."));
  // The catalog carries every discovered copy (active + shadowed); count only
  // enabled, non-shadowed copies for the headline summary.
  const activeCount = skills.filter((s) => s.enabled && !s.shadowed_by).length;
  return `<div class="centered skills-scroll">
    <section class="benchmark-section">
      <div class="section-heading">
        <span>Agent Skills</span>
        <small>${activeCount} active · bundled + <code>~/.agents/skills</code> + <code>${esc(state.info?.workspace || "workspace")}/.agents/skills</code></small>
      </div>
      <div class="button-row skills-actions">
        <input class="archive-search" data-input="skills-search" placeholder="Filter skills…" aria-label="Filter skills" value="${esc(state.skillsSearch || "")}" />
        <button type="button" class="primary" data-action="new-skill">New Skill…</button>
        <button type="button" data-action="import-skills">Import…</button>
      </div>
      <div class="skill-grid">${cards}</div>
    </section>
  </div>`;
}

// The enable/disable toggle + scope badge live in the card header. The toggle
// carries the scope + current state so the handler (toggle-skill) can flip it
// without a separate lookup. Shadowed copies disable the toggle and note the
// winning scope.
function skillToggle(skill) {
  const { name, scope, enabled, shadowed_by } = skill;
  const scopeLabel = scope ? scope.charAt(0).toUpperCase() + scope.slice(1) : "Workspace";
  const disabled = Boolean(shadowed_by);
  const label = enabled ? "Enabled" : "Disabled";
  if (disabled) {
    return `<span class="skill-scope skill-scope--shadowed" title="Shadowed by the ${shadowed_by} copy">${esc(scopeLabel)} · shadowed by ${esc(shadowed_by)}</span>`;
  }
  return `<button type="button"
      class="skill-toggle ${enabled ? "skill-toggle--on" : "skill-toggle--off"}"
      data-action="toggle-skill"
      data-skill="${esc(name)}"
      data-scope="${esc(scope || "")}"
      data-enabled="${enabled ? "true" : "false"}"
      role="switch"
      aria-checked="${enabled ? "true" : "false"}"
      aria-label="${label}: ${esc(name)}"
      title="Click to ${enabled ? "disable" : "enable"} this skill">
    <span class="skill-toggle-track"><span class="skill-toggle-thumb"></span></span>
    <span class="skill-scope">${esc(scopeLabel)}</span>
  </button>`;
}

// A skill's avatar is that skill's own mark in that skill's own hue — a grid
// of identical tiles tells the operator nothing about WHICH skill they are
// looking at. The hue comes from the SAME resolver the transcript's skill_load
// row uses (lib/tool-style.js), so the two surfaces cannot disagree about a
// skill's identity, and the mark stays the family wand because skills ship no
// icon assets of their own.
function skillAvatar(skill) {
  const hue = skillHueToken(skill.name).replace("--tool-", "");
  return `<div class="benchmark-icon skill-avatar"><span class="tc-id tc-id--${esc(hue)}">${icon("wand")}</span></div>`;
}

// Primary View + a kebab of secondary actions, keyed on the skill name so two
// cards never share an open menu — mirrors runCardActions / definitionCardActions
// so skills read as the same component as the rest of the Benchmark Lab. The
// card also carries data-context="skill" so the shared right-click context menu
// serves it the same way it serves benchmark run/definition cards. The kebab
// renders the ONE shared skill item list (skillMenuItems in _internal.js) minus
// the view item — the primary button covers it — so the two surfaces can't
// drift, and the scope gate (bundled/user copies are toggle-only) lives in the
// list itself.
export function skillCardActions(skill) {
  const name = skill.name;
  const cardKey = `skill:${skill.scope || "workspace"}:${name}`;
  const open = state.cardMenu === cardKey;
  const items = skillMenuItems(skill)
    .filter((item) => item !== "hr" && item.action !== "show-skill");
  const menu = open && items.length
    ? `<div class="overflow-menu card-menu" data-menu role="menu" aria-label="Skill actions">
        ${items.map((item) => menuItemButton(item)).join("")}
      </div>`
    : "";
  const canManage = items.length > 0;
  const primary = canManage
    ? `<button type="button" class="primary" data-action="show-skill" data-skill="${esc(name)}">View</button>`
    : `<button type="button" data-action="show-skill" data-skill="${esc(name)}">View</button>`;
  const kebab = canManage
    ? `<div class="menu-wrap">
        <button type="button" class="icon" data-action="toggle-card-menu" data-card="${esc(cardKey)}" aria-label="More actions" title="More — edit, delete">${icon("more-horizontal")}</button>
        ${menu}
      </div>`
    : "";
  return `<div class="run-actions">${primary}${kebab}</div>`;
}

function skillCard(skill) {
  const shortHash = String(skill.package_hash || "").replace(/^sha256:/, "").slice(0, 12);
  const meta = [];
  if (skill.license) meta.push(`License: ${esc(skill.license)}`);
  if (skill.compatibility) meta.push(`Compat: ${esc(skill.compatibility)}`);
  const oneLiner = skill.short_description || skill.description || "";
  const shadowedClass = skill.shadowed_by ? " skill-card--shadowed" : "";
  return `<article class="benchmark-definition hover-lift${shadowedClass}" data-context="skill" data-skill="${esc(skill.name)}" data-scope="${esc(skill.scope || "")}">
    ${skillAvatar(skill)}
    <div class="benchmark-copy">
      <strong>${esc(skill.name)}</strong>
      <p>${esc(oneLiner)}</p>
      <small>${meta.length ? meta.join(" · ") + " · " : ""}<code>sha256:${esc(shortHash)}</code></small>
    </div>
    <div class="skill-card-controls">
      ${skillToggle(skill)}
      ${skillCardActions(skill)}
    </div>
  </article>`;
}
