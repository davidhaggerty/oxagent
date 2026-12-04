// Provider-config-domain handlers. The provider chrome (new/edit/activate/
// delete, discovery, connection/settings/gateway-settings) lives in shell.js
// since it reads like app shell; this module owns the provider *form* submit
// (saveProvider) and wizard-add-provider (reached from inside the run wizard but
// delegates to the provider setup modal).
//
// Each submit receives { event, form, data, id }.

import { state } from "../state.js";
import { providerModal, replayProviderModal, connectionModal, saveProvider, saveConnection, discoverModels, closeModal, resetSystemPromptSelection, previewPromptForm, pushModalLayer, runWizardModal } from "../render.js";
import { confirmModal, showToast } from "../render.js";
import { gateway, mutate, refreshAll } from "../api.js";
import { requestRender } from "../state/render-scheduling.js";

/// Flip a role toggle in place. An open Providers modal is never re-rendered on
/// a state write (re-rendering a live dialog steals focus from the control that
/// was just clicked), so the button carries its own new state — the same
/// contract the Settings segments follow.
function syncBrainToggle(button, role) {
  const big = role !== "small";
  button.dataset.role = big ? "small" : "big";
  button.classList.toggle("is-big", big);
  button.classList.toggle("is-small", !big);
  const label = big ? "Big Brain" : "Small Brain";
  const next = big ? "Small Brain" : "Big Brain";
  button.setAttribute("aria-label", `${label} — switch to ${next}`);
  button.title = `${label} — click to make this a ${next}`;
}

/// Write the archive latch and repaint. The one provider write that MOVES a row
/// between groups, so it repaints its own dialog (every other write here leaves
/// a live dialog alone to keep focus).
async function writeArchive(agentId, archived) {
  await mutate(
    async () => {
      const payload = await gateway(
        `/api/v1/provider-config/providers/${encodeURIComponent(agentId)}/archive`,
        { method: "PATCH", body: { archived } },
      );
      state.providerConfig = payload;
      // Archiving the profile that was the default re-pairs the default to the
      // first live profile; name the replacement rather than letting the next
      // unpinned send land somewhere unexpected.
      const repaired = payload?.default_agent_repaired_to;
      if (repaired) showToast(`Default model moved to ${repaired}`);
      replayProviderModal()();
    },
    () => requestRender(),
  );
}

export const clicks = {
  /// Brain-role switch (the mark on a composer model row and on a provider
  /// row). `data-role` carries the role being switched TO. The write is narrow
  /// by design and its response is the whole provider-config payload, so
  /// applying it keeps the picker open and flips the mark in place instead of
  /// reloading every surface for one word.
  async "toggle-agent-role"({ target }) {
    const agentId = target.dataset.agent;
    const role = target.dataset.role;
    if (!agentId || !role) return;
    await mutate(
      async () => {
        state.providerConfig = await gateway(
          `/api/v1/provider-config/providers/${encodeURIComponent(agentId)}/role`,
          { method: "PATCH", body: { role } },
        );
        syncBrainToggle(target, role);
      },
      () => requestRender(),
    );
  },
  // Archive or restore a model profile (the provider list's row control). A
  // retired model — a free tier that ended, a slug the upstream dropped — stops
  // being OFFERED (this list's live groups, the composer's picker, automatic
  // selection) while the row and its model string stay, so recorded runs, logs,
  // and artifacts keep resolving. `data-archived` names the state being written.
  async "archive-provider"({ target }) {
    const agentId = target.dataset.agent;
    if (!agentId) return;
    await writeArchive(agentId, target.dataset.archived === "1");
  },
  // The connection heading's wholesale control. One write latches EVERY model
  // profile riding the connection — a canceled provider subscription retires
  // the whole group at once — and "Restore" brings them all back. The server
  // names the covered ids so the toast can count what moved, and the default
  // repair lands the same way the per-profile archive reports it.
  async "archive-connection"({ target }) {
    const connectionId = target.dataset.connection;
    if (!connectionId) return;
    const archived = target.dataset.archived === "1";
    await mutate(
      async () => {
        const payload = await gateway(
          `/api/v1/provider-config/connections/${encodeURIComponent(connectionId)}/archive`,
          { method: "PATCH", body: { archived } },
        );
        state.providerConfig = payload;
        const count = (payload?.archived_profile_ids ?? []).length;
        const noun = count === 1 ? "model" : "models";
        showToast(archived ? `Archived ${count} ${noun}` : `Restored ${count} ${noun}`);
        const repaired = payload?.default_agent_repaired_to;
        if (repaired) showToast(`Default model moved to ${repaired}`);
        replayProviderModal()();
      },
      () => requestRender(),
    );
  },
  // The delete confirm's escape hatch. Delete destroys the profile row; this is
  // the reversible form of the same intent, so the dialog offers it in place of
  // making the operator back out and find the row again.
  async "archive-instead"({ target }) {
    const agentId = target.dataset.agent;
    if (!agentId) return;
    closeModal();
    await writeArchive(agentId, true);
  },
  // Reached from the run wizard when no usable provider exists. Keep the run
  // wizard open as the parent surface: push a return layer so saving or
  // cancelling the provider setup pops back into the still-open wizard (its
  // selected models + benchmark intact) — the #655 modal return-layer
  // contract. The old behavior closed the wizard and opened the provider
  // setup as a top-level modal, abandoning the wizard's context.
  "wizard-add-provider"() {
    pushModalLayer(() => runWizardModal(state.runWizardBenchmarkId));
    providerModal("", "setup");
  },
  // Discard prompt-selection edits and restore the selection from form open.
  "reset-system-prompt-selection"() {
    resetSystemPromptSelection();
  },
  // Toggle the assembled-prompt preview panel (base OxAgent prompt + custom).
  "preview-prompt"() {
    previewPromptForm();
  },
  "new-connection"() {
    // Drilling from the provider surface into the single-pane connection form:
    // remember the exact provider view so saving/closing this surface returns
    // to it instead of closing the whole dialog (and instead of collapsing an
    // EDIT view into the blank "Add Provider" form).
    pushModalLayer(replayProviderModal());
    connectionModal();
  },
  "edit-connection"({ target }) {
    pushModalLayer(replayProviderModal());
    connectionModal(target.dataset.connection);
  },
  "add-model"({ target }) {
    pushModalLayer(replayProviderModal());
    providerModal("", "model", target.dataset.connection);
  },
  "discover-connection-models"() {
    discoverModels(false, "connection");
  },
  "delete-connection"({ target }) {
    // A connection owns its model profiles, so the delete cascades: one confirm
    // retires the whole group instead of demanding a row-by-row detach first.
    // The server still refuses when the group is the ONLY thing configured —
    // that message lands in the toast.
    confirmModal({
      title: "Delete connection?",
      message: "This removes the connection, its stored key, and every model profile that uses it.",
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => mutate(
        () => gateway(`/api/v1/provider-config/connections/${encodeURIComponent(target.dataset.connection)}`, { method: "DELETE" }),
        async () => { closeModal(); await refreshAll(); },
      ),
    });
  },
};

export const submits = {
  provider({ form, data }) {
    saveProvider(form, data);
  },
  connection({ form, data }) {
    saveConnection(form, data);
  },
};
