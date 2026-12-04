// Composer control-surface actions: model selection, per-session
// reasoning-effort (the thinking picker), and the permission pill's
// approval-policy writes. Every write targets the same routes the deep
// surfaces (Session Settings modal, header select before it) used — the pill
// and popover are shortcuts, not new contracts.

import { state, esc, rememberAgentSelection, setPickerAuto, getFullAccess, toggleModelFavorite } from "../state.js";
import { showToast } from "../render/_internal.js";
import {
  gateway,
  mutate,
  patchSessionSetting,
  getFullAccessState,
  setFullAccess,
  loadCore,
} from "../api.js";
import { requestRender, markRendered } from "../state/render-scheduling.js";
import { noteContextModelChanged } from "../state/context-usage.js";
import { toggleDictation, setVoicePolish, voicePolishEnabled } from "../voice.js";

export const clicks = {
  /// Composer mic: toggle voice dictation. Phase guards live in the service —
  /// a click while transcribing or installing is a deliberate no-op, and the
  /// button's title always names the current phase.
  async "voice-toggle"() {
    await toggleDictation();
  },

  /// Voice polish switch: a client-side preference (localStorage), so the
  /// flip is local — no server state, no gateway round-trip. The re-render
  /// repaints the switch in place; the popover stays open (detailsOpenAttr).
  async "toggle-voice-polish"() {
    setVoicePolish(!voicePolishEnabled());
    requestRender();
    markRendered();
  },

  /// Model popover item: pin (or clear → Default) the session's agent. Same
  /// PATCH + remember-contract the header select's change handler owned; the
  /// session list reloads so every surface reading the pin agrees. A manual
  /// pick also clears any residual one-shot routing arm (the `retry-router`
  /// re-arm), so a freshly pinned model is never silently re-routed. The
  /// gateway re-expresses the session's thinking pin on the new profile's
  /// dialect at the switch (a `high` capping a max-less ladder follows the
  /// next dialect's ceiling) and returns the post-switch pin, which the
  /// mirror picks up so the picker reads seamlessly without re-hydration.
  async "composer-select-agent"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const agentId = target.dataset.agent || "";
    setPickerAuto(false, sessionId);
    rememberAgentSelection(agentId);
    const id = encodeURIComponent(sessionId);
    let remappedEffort;
    let responseCarriedPin = false;
    await mutate(
      async () => {
        const res = await gateway(
          `/api/v1/sessions/${id}/agent`,
          { method: "PATCH", body: { agent_id: agentId || null } },
        );
        // An older gateway omits the key; leave the mirror to the next
        // hydration instead of guessing.
        if (res && typeof res === "object" && "reasoning_effort" in res) {
          responseCarriedPin = true;
          remappedEffort = res.reasoning_effort ?? null;
        }
      },
      async () => {
        if (responseCarriedPin) {
          const mirror = (state.reasoningOverrides ||= {});
          const previous = mirror[sessionId] ?? { value: null, default: null };
          mirror[sessionId] = { value: remappedEffort, default: previous.default ?? null };
        }
        await loadCore();
        await noteContextModelChanged(sessionId);
        requestRender();
        markRendered();
      },
    );
  },

  /// A model row's favorite pin: toggle the row's id in the localStorage
  /// list and re-render — the picker's sections re-derive from the list, so
  /// the row's copy moves into (or out of) the top Favorites section and the
  /// star ink follows. No gateway write: favorites are this device's view.
  "composer-toggle-favorite"({ target }) {
    const id = target.dataset.agent || "";
    if (!id) return;
    toggleModelFavorite(id);
    requestRender();
  },

  /// Thinking picker item. `data-value` carries the stored level directly
  /// ("off"|"minimal"|"low"|"medium"|"high") — toggle-shaped providers write
  /// `medium` for On, which reads back as On on their two-state control.
  /// Optimistic mirror update; on error the mirror reverts and a toast
  /// surfaces the failure (the temperature pill's contract).
  async "set-reasoning-effort"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const value = target.dataset.value || "off";
    const mirror = (state.reasoningOverrides ||= {});
    const previous = mirror[sessionId] ?? { value: null, default: null };
    mirror[sessionId] = { value, default: previous.default ?? null };
    requestRender();
    try {
      const res = await patchSessionSetting(sessionId, "reasoning_effort", value);
      mirror[sessionId] = { value: res.reasoning_effort ?? null, default: previous.default ?? null };
    } catch (err) {
      mirror[sessionId] = previous;
      showToast(`Couldn't save thinking level: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },

  /// Reset-to-profile-default: PATCH null clears the override (the same write
  /// the Session Settings surface would make).
  async "reset-reasoning-effort"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const mirror = (state.reasoningOverrides ||= {});
    const previous = mirror[sessionId] ?? { value: null, default: null };
    mirror[sessionId] = { value: null, default: previous.default ?? null };
    requestRender();
    try {
      const res = await patchSessionSetting(sessionId, "reasoning_effort", null);
      mirror[sessionId] = { value: res.reasoning_effort ?? null, default: previous.default ?? null };
    } catch (err) {
      mirror[sessionId] = previous;
      showToast(`Couldn't reset thinking level: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },

  /// Permission pill menu item: write the approval policy for this session.
  /// Choosing a rung while Full Access is active is a step DOWN out of the
  /// composed state — BOTH dials clear first (the disable path), then the
  /// rung stamps; a lingering full-access sandbox override would silently
  /// re-compose Full Access the next time the policy reached unattended.
  async "set-approval-policy-pill"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const policy = target.dataset.policy;
    if (!["prompt", "workspace", "unattended"].includes(policy)) return;
    const mirror = (state.approvalPolicies ||= {});
    const previous = mirror[sessionId] ?? { value: null, default: null };
    mirror[sessionId] = { value: policy, default: previous.default ?? null };
    requestRender();
    try {
      if (getFullAccess(sessionId)) await setFullAccess(sessionId, false);
      await patchSessionSetting(sessionId, "approval_policy", policy);
      const fullAccess = await getFullAccessState(sessionId);
      (state.fullAccess ||= {})[sessionId] = fullAccess.active;
      mirror[sessionId] = { value: policy, default: previous.default ?? null };
    } catch (err) {
      mirror[sessionId] = previous;
      showToast(`Couldn't save permission mode: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
};
