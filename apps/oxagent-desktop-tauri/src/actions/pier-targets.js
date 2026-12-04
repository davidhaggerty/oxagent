// External (`pier:`) target handlers: the wizard's way into
// `[benchmark.pier.targets]`.
//
// A save rides the ordinary config reload server-side (validate → write
// config.toml → swap the generation), so the roster the wizard renders next is
// the gateway's truth, not the form's guess, and a saved target is runnable on
// the next launch. Failures stay in the open form as a toast: the server's
// message names the fix ("already exists — pick another name"), so closing the
// editor on one would only lose the typing.

import { state } from "../state.js";
import {
  showToast,
  confirmModal,
  pushModalLayer,
  runWizardModal,
  pierTargetModal,
} from "../render.js";
import {
  refreshBenchmarkTargets,
  refreshPierTargets,
  savePierTarget,
  deletePierTarget,
} from "../api.js";

/// Return to the run wizard when the editor closes — the same #655 return-layer
/// contract "Add model" follows, so the operator's selections survive the
/// detour.
function returnToWizard() {
  if (state.runWizardBenchmarkId) pushModalLayer(() => runWizardModal(state.runWizardBenchmarkId));
}

/// An external target is also a run target (`pier:<name>` joins the same
/// roster), so both lists are re-read after every change.
async function reloadRosters() {
  await Promise.all([refreshBenchmarkTargets(), refreshPierTargets()]);
}

/// The form's fields, in the shape the route takes. `args` is one argument per
/// line — the harness receives them verbatim.
function formTarget(form) {
  const value = (name) => form.querySelector(`[name="${name}"]`)?.value ?? "";
  return {
    name: value("name").trim(),
    model: value("model").trim(),
    args: value("args")
      .split("\n")
      .map((arg) => arg.trim())
      .filter(Boolean),
  };
}

export const clicks = {
  async "new-pier-target"() {
    returnToWizard();
    await refreshPierTargets();
    pierTargetModal();
  },
  async "edit-pier-target"({ target }) {
    returnToWizard();
    await refreshPierTargets();
    pierTargetModal(target.dataset.name);
  },
  // Back to the roster + a blank form, without leaving the editor.
  "cancel-pier-target-edit"() {
    pierTargetModal();
  },
  // Seed the form from a target that already runs: its `args` are a working
  // agent configuration, and inventing one from scratch is the hard part.
  "pier-copy-from"({ target }) {
    const chosen = (state.pierTargets?.targets || []).find((entry) => entry.name === target.value);
    const form = target.closest("form");
    if (!chosen || !form) return;
    const args = form.querySelector('[name="args"]');
    const model = form.querySelector('[name="model"]');
    if (args) args.value = (chosen.args || []).join("\n");
    if (model) model.value = chosen.model || "";
  },
  "delete-pier-target"({ target }) {
    const name = target.dataset.name || "";
    confirmModal({
      title: "Delete external target?",
      message: `pier:${name} stops being selectable for any benchmark. Runs it already produced keep their rows.`,
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: async () => {
        try {
          await deletePierTarget(name);
          await refreshBenchmarkTargets();
          showToast(`Deleted pier:${name}`, "info");
          pierTargetModal();
        } catch (error) {
          showToast(error?.message || "Couldn't delete that target.", "bad");
          pierTargetModal();
        }
      },
    });
  },
};

export const submits = {
  async "pier-target"({ form }) {
    const target = formTarget(form);
    const editing = form.dataset.editing || "";
    if (!target.name || !target.model || !target.args.length) {
      showToast("Name, model, and at least one argument are required.", "warn");
      return;
    }
    try {
      const roster = await savePierTarget(target, editing);
      await refreshBenchmarkTargets();
      const saved = roster?.targets?.find((entry) => entry.name === target.name);
      showToast(
        `${editing ? "Saved" : "Added"} ${saved?.id || `pier:${target.name}`} — it is selectable now.`,
        "info",
      );
      // Land back on the editor with the roster + a blank form, so the next
      // target (or a fix to this one) is one click away.
      pierTargetModal();
    } catch (error) {
      showToast(error?.message || "Couldn't save that target.", "bad");
    }
  },
};
