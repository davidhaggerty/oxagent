// The external-target editor: `[benchmark.pier.targets]` as a form.
//
// A pier target is not a provider profile. Its `args` ARE the agent
// configuration the container runs — the agent selection, the model id, and the
// `--ak` kwargs — which is why this surface edits them verbatim and seeds a new
// target by copying an existing one instead of inventing a template nobody can
// run. A save is an ordinary config reload server-side (validated, written to
// `config.toml`, live generation swapped), so a target added here is runnable
// on the next launch with no hand-edit and no restart.

import { state, esc } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

/// The harness prerequisites a target cannot supply for itself: machine paths
/// and the key reference. Rendered as one honest status line instead of a
/// disabled button the operator has to guess about.
function harnessNotice(harness) {
  if (!harness) {
    return `<p class="hint">The target roster did not load — reopen this surface to retry.</p>`;
  }
  if (!harness.enabled) {
    return `<div class="wizard-setup-banner"><strong>This host's Pier harness is off.</strong>
      <p>A target saved now is kept, but no <code>pier:&lt;name&gt;</code> id joins a run until
      <code>[benchmark.pier] enabled = true</code>. The section's <code>project</code>,
      <code>dataset</code>, and <code>runs_dir</code> are machine paths — set them once.</p></div>`;
  }
  if (!harness.configured) {
    return `<div class="wizard-setup-banner"><strong>The harness has no dataset/run paths.</strong>
      <p>Set <code>project</code>, <code>dataset</code> (or a named <code>datasets</code> map), and
      <code>runs_dir</code> under <code>[benchmark.pier]</code> — a cell resolves its task directory
      through them.</p></div>`;
  }
  return `<p class="hint">Harness armed · key <code>${esc(harness.api_key_env)}</code>${
    harness.api_key_ref ? ` from <code>${esc(harness.api_key_ref)}</code>` : " (none configured)"
  } · runs land in <code>${esc(harness.runs_dir)}</code></p>`;
}

function targetRow(target) {
  const pin = target.reasoning_effort
    ? `<span class="pill">${esc(target.reasoning_effort)}</span>`
    : "";
  return `<li class="pier-target-row">
    <div class="pier-target-row-head">
      <code class="pier-target-name">${esc(target.id || `pier:${target.name}`)}</code>
      ${pin}
    </div>
    <small class="pier-target-row-model">${esc(target.model || "no model set")}</small>
    <div class="pier-target-row-actions">
      <button type="button" class="link" data-action="edit-pier-target" data-name="${esc(target.name)}">Edit</button>
      <button type="button" class="link danger" data-action="delete-pier-target" data-name="${esc(target.name)}">Delete</button>
    </div>
  </li>`;
}

/// `editName` opens the form pre-filled for that target; empty opens it as a
/// new target, seeded from the first configured one (a runnable agent
/// configuration is the part nobody can guess).
export function pierTargetModal(editName = "") {
  const roster = state.pierTargets;
  const targets = roster?.targets || [];
  const editing = editName ? targets.find((target) => target.name === editName) || null : null;
  const seed = editing || targets[0] || null;
  const subtitle = editing
    ? `Editing ${editing.id || `pier:${editing.name}`} — the harness re-reads it on the next launch.`
    : "Each cell runs one pier run inside the task's container: the harness owns the agent, the model, and the score.";
  const copyOptions = targets
    .map((target) => `<option value="${esc(target.name)}">${esc(target.id || target.name)}</option>`)
    .join("");
  const copyRow = editing || !targets.length
    ? ""
    : `<label>Copy settings from<select data-action="pier-copy-from">${copyOptions}</select></label>
       <p class="auto-help">A target's arguments are its whole agent configuration — copying a working one is the reliable start.</p>`;

  showModal(`
    ${modalHead({ title: editing ? "Edit external target" : "External targets", subtitle, eyebrow: "RUN BENCHMARK" })}
    <div class="pier-target-editor">
      ${harnessNotice(roster?.harness)}
      ${targets.length ? `<ul class="pier-target-list">${targets.map(targetRow).join("")}</ul>` : ""}
      <form class="form-stack" data-form="pier-target" data-editing="${esc(editing?.name || "")}">
        <h3>${editing ? `Edit ${esc(editing.name)}` : "New target"}</h3>
        <label>Name<input name="name" value="${esc(editing?.name || "")}" placeholder="deepseek-flash" required ${editing ? "" : "autofocus"}></label>
        <p class="auto-help">The roster id is <code>pier:&lt;name&gt;</code> — letters, digits, <code>-</code> and <code>_</code>.</p>
        <label>Model<input name="model" value="${esc(editing?.model || seed?.model || "")}" placeholder="deepseek-flash" required></label>
        <p class="auto-help">Recorded on the cell and shown in the picker. The model the harness actually runs is the one in <code>args</code>.</p>
        ${copyRow}
        <label>Arguments<textarea name="args" rows="8" spellcheck="false">${esc((editing?.args || seed?.args || []).join("\n"))}</textarea></label>
        <p class="auto-help">One argument per line, passed to <code>pier run</code> verbatim. The agent selection (<code>--agent-import-path</code>), the model id (<code>-m</code>), and the agent kwargs (<code>--ak key=value</code>, e.g. <code>base_url</code> / <code>temperature</code> / <code>reasoning_effort</code>) live here.</p>
        <div class="form-row">
          <button class="primary" type="submit">${editing ? "Save target" : "Add target"}</button>
          ${editing ? `<button type="button" class="link" data-action="cancel-pier-target-edit">Cancel edit</button>` : ""}
        </div>
      </form>
    </div>`);
}
