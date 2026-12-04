// Swarm-domain handlers: the composer mode control, the swarm Stop button, the
// post-completion summary dismiss, child-card expand/collapse, and the
// empty-state nudge dismiss. The send-message submit branches on swarm mode in
// sessions.js (it owns the form the composer shares with plain chat). Each
// click handler receives { event, target, sessionId }.

import {
  state,
  setAgentsMode,
  setSwarmLaunchArmed,
  setPickerAuto,
  grugSurface,
  swarmStop,
  clearSwarm,
  toggleChildExpand,
  retryChildReceipt,
  toggleSwarmActivity,
  isSwarmActive,
  launchSwarm,
  setSwarmWorkerCount,
  isUuid,
  isRouterActive,
  cancelRouter,
  clearRouter,
  setSwarmApprovalPolicy,
  setSwarmChildSandbox,
  setSwarmApplyPolicy,
  swarmChildSandbox,
  setSwarmWorkerRoster,
  setSwarmWorkerReasoning,
  setSwarmWorkerReasoningMap,
  swarmWorkerRoster,
  setGrugRosterMirror,
  grugRosterMirror,
  crewPayloadForSession,
  getPlanMode,
  setPlanModeMirror,
  getBenchmarkMode,
  setBenchmarkModeMirror,
  postWaveNote,
  providers,
} from "../state.js";
import { requestRender } from "../state.js";
import { setRunViewTab } from "../state/run-view.js";
import {
  dismissChatSubagentsStrip,
} from "../state/chat-subagents.js";
import { confirmModal, closeModal, showToast, swarmSettingsModal } from "../render.js";
import {
  mutate,
  gateway,
  refreshSwarmSettings,
  refreshSwarmCrews,
  refreshWorkspaceGitState,
  bootstrapGit,
  setPlanMode,
  currentSystemPromptOverride,
  enableBenchmarkMode,
  disableBenchmarkMode,
  hydrateBenchmarkMode,
  snapshotBenchPrior,
  clearBenchPrior,
  saveSwarmCrew,
  deleteSwarmCrew,
  patchGrugRoster,
  refreshDelegations,
} from "../api.js";

function toggleDelegationWindow(target) {
  const opening = !state.floatWindows.swarm.open;
  const pill = target?.closest?.(".agents-pill");
  if (pill) pill.open = false;
  toggleSwarmActivity();
  if (opening) return refreshDelegations(state.selectedSessionId);
}

export const clicks = {
  // The Grug pill's two-state menu (Off / On) — the one delegation control.
  // Both states take the ordinary chat Send path; they differ only in whether
  // the delegation family rides the server's wire surface. Turning it off
  // writes an explicit "off" so it wins over a stale swarm-launch stamp, and
  // turning it on is the operator granting the family every turn — neither
  // forces a worker, a planning turn, or a git setup. A live swarm or router
  // run is confirmed before the switch tears it down.
  async "set-agents-mode"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const value = target.dataset.value;
    // Legacy values normalize: the old three-state pill's Solo is Off, and
    // Subagents/Swarm both meant the family was armed — On.
    const mode = value === "on" || value === "subagents" || value === "swarm"
      ? "on"
      : value === "off" || value === "solo"
        ? "off"
        : null;
    if (!mode) return;
    const swarmLive = isSwarmActive(sessionId);
    const routerLive = isRouterActive(sessionId);
    const apply = async () => {
      const stopped = !swarmLive || await swarmStop();
      if (routerLive) await cancelRouter();
      setAgentsMode(mode, sessionId);
      clearSwarm(sessionId);
      clearRouter(sessionId);
      // Off also retires a deliberate launch arm: the arm exists to route one
      // Send, and carrying it under Off is exactly the hidden third composer
      // mode this replaced.
      if (mode === "off") setSwarmLaunchArmed(false, sessionId);
      // Only PATCH when the server surface must move. Off is written
      // explicitly (never "auto") so an ordinary Send cannot inherit an old
      // launch stamp; On admits the family every turn.
      if (grugSurface(sessionId) !== mode) await patchGrugSurface(sessionId, mode);
      if (stopped) state.error = null;
      state.lastFailedOp = null;
      requestRender();
      // The toggle rebuilds the composer footer and morphdom's rebuild drops
      // focus to <body> — put it back on the draft (R33).
      requestAnimationFrame(() => document.querySelector('textarea[data-input="draft"]')?.focus());
    };
    if ((swarmLive || routerLive) && !(mode === "on" && swarmLive)) {
      const liveMode = swarmLive ? "swarm" : "Auto";
      confirmModal({
        title: `Turn Grug swarm ${mode}?`,
        message: `This stops the active ${liveMode} run. The partial transcript stays.`,
        confirmLabel: `Stop ${liveMode} and switch`,
        destructive: true,
        onConfirm: apply,
      });
      return;
    }
    await apply();
  },
  // "Run as Swarm…" — the deliberate launch quick action. Arms ONE launch for
  // this session (the composer shows the launch bar and its launch-specific
  // options) and loads what that launch needs: the gateway's worker bounds,
  // the saved Crews, and the workspace git probe. Send launches the swarm; the
  // arm clears with the launch or Cancel, and it is never persisted — this is
  // a quick action, not a third composer mode.
  "arm-swarm-launch"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    setSwarmLaunchArmed(true, sessionId);
    refreshSwarmSettings();
    refreshSwarmCrews();
    refreshWorkspaceGitState();
    requestRender();
    requestAnimationFrame(() => document.querySelector('textarea[data-input="draft"]')?.focus());
  },
  "disarm-swarm-launch"() {
    setSwarmLaunchArmed(false, state.selectedSessionId);
    requestRender();
  },
  /// The composer's subagent-model checkbox (Agents pill popover): toggling
  /// one profile rewrites the session's `oxagent.grug_roster.workers` — any
  /// configured profile is pickable, and the stored list IS the effective
  /// roster. The last pick cannot be removed (a delegation run with no
  /// workers can't do anything).
  async "toggle-subagent-model"({ target }) {
    const id = state.selectedSessionId;
    const agentId = target.dataset.value;
    if (!id || !agentId) return;
    const known = new Set(providers().map((provider) => provider.agent_id).filter(Boolean));
    const server = (grugRosterMirror(id)?.roster?.workers || []).filter((workerId) =>
      known.has(workerId),
    );
    const current = server.length ? server : swarmWorkerRoster(id).filter((a) => known.has(a));
    const next = current.includes(agentId)
      ? current.filter((a) => a !== agentId)
      : [...current, agentId].sort();
    if (!next.length) {
      showToast("Keep at least one subagent model — add another before removing the last.", "warn");
      target.checked = true;
      return;
    }
    const previous = grugRosterMirror(id);
    setGrugRosterMirror(id, {
      ...(previous || {}),
      roster: { ...(previous?.roster || {}), workers: next },
    });
    try {
      const payload = await patchGrugRoster(id, { workers: next });
      if (payload) {
        setGrugRosterMirror(id, { ...(previous || {}), ...payload, surface: payload.surface || previous?.surface });
      }
    } catch (error) {
      if (previous) setGrugRosterMirror(id, previous);
      else if (id) setGrugRosterMirror(id, {});
      showToast(error?.message || "Couldn't save the subagent model.", "warn");
      target.checked = !target.checked;
      requestRender();
      return;
    }
    requestRender();
  },

  /// "Reset to defaults" (Agents pill → this thread's pin list): clearing the
  /// pins is the documented per-axis clear — PATCH `workers: []` — so the
  /// thread follows the configured defaults again and nothing else on the
  /// roster moves. The legacy local selection is cleared the same way, or the
  /// thread would keep rendering its old pins from localStorage.
  async "reset-subagent-roster"() {
    const id = state.selectedSessionId;
    if (!id) return;
    const previous = grugRosterMirror(id);
    setSwarmWorkerRoster([], id);
    if (previous?.roster) {
      const { workers: _unpinned, ...rest } = previous.roster;
      setGrugRosterMirror(id, { ...previous, roster: rest });
    }
    try {
      const payload = await patchGrugRoster(id, { workers: [] });
      if (payload) setGrugRosterMirror(id, { ...(previous || {}), ...payload });
      showToast("Following the default subagent roster again.", "info");
    } catch (error) {
      if (previous) setGrugRosterMirror(id, previous);
      showToast(error?.message || "Couldn't reset the subagent roster.", "warn");
    }
    requestRender();
  },

  /// A privileged-children arm (Workers → Privileged children): stored
  /// verbatim on the roster; the server re-checks the session posture before
  /// the full-access arm has any effect.
  async "toggle-grug-arm"({ target }) {
    const id = state.selectedSessionId;
    const axis = target.dataset.value;
    if (!id || !["direct_writes", "full_access_children"].includes(axis)) return;
    const armed = target.checked;
    const previous = grugRosterMirror(id);
    setGrugRosterMirror(id, {
      ...(previous || {}),
      roster: { ...(previous?.roster || {}), [axis]: armed },
    });
    try {
      const payload = await patchGrugRoster(id, { [axis]: armed });
      if (payload) {
        setGrugRosterMirror(id, { ...(previous || {}), ...payload, surface: payload.surface || previous?.surface });
      }
      showToast(
        axis === "full_access_children"
          ? armed
            ? "Full-access children armed — a grug_agent call may run one child with this session's Full Access posture."
            : "Full-access children disarmed."
          : armed
            ? "Direct edits armed — one subagent at a time may write the real tree."
            : "Direct edits disarmed.",
        "info",
      );
    } catch (error) {
      if (previous) setGrugRosterMirror(id, previous);
      else if (id) setGrugRosterMirror(id, {});
      target.checked = !armed;
      showToast(error?.message || "Couldn't save the setting.", "warn");
    }
    requestRender();
  },

  // The error banner's "Stop Auto": disarm the picker's one-shot Auto and
  // drop the failed router state. No confirm — the run already ended.
  "clear-picker-auto"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    setPickerAuto(false, sessionId);
    clearRouter(sessionId);
    requestRender();
  },
  // Plan mode toggle — orthogonal to Chat/Auto/Swarm (it layers on whichever
  // dispatch mode is active). Flips the local mirror for an immediate visual
  // response, then PATCHes the server override. On error the mirror reverts so
  // the toggle never shows a state the backend doesn't hold.
  "toggle-plan-mode"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const next = !getPlanMode(sessionId);
    setPlanModeMirror(next, sessionId);
    requestRender();
    setPlanMode(sessionId, next).catch((error) => {
      // Revert the optimistic flip on failure and surface the error.
      setPlanModeMirror(!next, sessionId);
      state.error = `Failed to ${next ? "enable" : "disable"} plan mode: ${error?.message || error}`;
      requestRender();
    });
  },
  // Benchmark-mode toggle — the "Bench" pill beside Plan. ON pins the seeded
  // benchmark-engineer preset as the session system-prompt override (the same
  // write the System Prompt modal makes); a custom prompt is never silently
  // replaced (confirm first) and never lost — the prior override is
  // snapshotted and restored when Bench turns off. OFF only touches the
  // override while it is still the preset body (equality check, the desktop
  // mirror of `/benchmark-mode`'s safety rules).
  "toggle-benchmark-mode"({ target } = {}) {
    // The thread ⋯ menu's Bench Mode item round-trips its session, so the
    // toggle works on the right thread from a menu opened on any row; the
    // composer pill path falls through to the selected session.
    const sessionId = target?.dataset?.session || state.selectedSessionId;
    if (!sessionId) return;
    const fail = (prefix, revert) => (error) => {
      if (revert) revert();
      state.error = `${prefix}: ${error?.message || error}`;
      requestRender();
    };
    if (getBenchmarkMode(sessionId)) {
      const flipBack = () => setBenchmarkModeMirror(true, sessionId);
      setBenchmarkModeMirror(false, sessionId);
      requestRender();
      disableBenchmarkMode(sessionId)
        .then((cleared) => {
          // A foreign override appeared under the mirror — leave it and
          // re-hydrate so the pill reflects the real state.
          if (!cleared) return hydrateBenchmarkMode(sessionId).then(() => requestRender());
        })
        .catch(fail("Failed to turn off benchmark mode", flipBack));
      return;
    }
    const enable = () => {
      enableBenchmarkMode(sessionId)
        .then(() => {
          setBenchmarkModeMirror(true, sessionId);
          requestRender();
        })
        .catch(fail("Failed to turn on benchmark mode"));
    };
    currentSystemPromptOverride(sessionId)
      .then((current) => {
        if (!current) {
          // Fresh enable over no override — drop any snapshot left by an
          // earlier Bench cycle so a later OFF clears to none.
          clearBenchPrior(sessionId);
          enable();
          return;
        }
        // Never silently clobber operator-authored text — the explicit
        // confirm is the pill-form of requiring `/benchmark-mode on`. The
        // prior override is snapshotted and comes back when Bench turns off.
        confirmModal({
          title: "Replace your custom system prompt?",
          message: "Benchmark mode pins the benchmark-engineer preset as this session's system prompt, replacing the custom override currently in effect. Your current prompt is saved and will be restored when you turn Bench off.",
          confirmLabel: "Replace with Bench preset",
          destructive: true,
          onConfirm: () => {
            snapshotBenchPrior(sessionId, current);
            enable();
          },
        });
      })
      .catch(fail("Failed to turn on benchmark mode"));
  },
  "retry-swarm"() {
    const goal = state.swarm?.goal || state.lastUserMessageBySession?.[state.selectedSessionId];
    if (!goal) return;
    clearSwarm(state.selectedSessionId);
    // A retry is a deliberate launch: arm it so the launch bar (and its
    // options) shows while the run starts, then fire.
    setSwarmLaunchArmed(true, state.selectedSessionId);
    setAgentsMode("on", state.selectedSessionId);
    refreshSwarmSettings();
    refreshWorkspaceGitState();
    launchSwarm(goal);
  },
  // The desktop sibling of `oxagent sessions git-bootstrap` (the gateway's
  // POST /sessions/:id/git-bootstrap): swarm's worktree isolation needs a git
  // repository, and the workspace-lacks-one hint is the only in-band path to
  // fix it. Confirmed before it fires — the baseline commit captures the
  // Workspace's current files.
  "git-bootstrap"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    confirmModal({
      title: "Initialize Git in this workspace?",
      message: "Grug Swarm branches child worktrees from the workspace's git HEAD, so a folder without a repository can't run one. A baseline commit of the current files will be created — your Git config is never touched, and an existing repository is left alone.",
      confirmLabel: "Initialize Git",
      onConfirm: () => {
        mutate(
          () => bootstrapGit(sessionId),
          async (result) => {
            showToast(result?.initialized ? "Git repository initialized." : "Git repository ready.", "good");
            // The probe cache now knows the workspace is a repository; the
            // hint swaps out for the ready bar on the next render.
            state.workspaceGit = { sessionId, isRepo: true, checked: true };
            requestRender();
          },
        );
      },
    });
  },
  // Cancel the active swarm run. A swarm is expensive (multiple children +
  // isolated worktrees), so confirm before tearing it down — the same pattern
  // as archive/delete. The confirm modal's onConfirm runs on form submit.
  "stop-swarm"() {
    confirmModal({
      title: "Stop swarm?",
      message: "This cancels the Big-Brain turn and any in-flight small-Brain children. Worktrees are torn down. The partial transcript stays.",
      confirmLabel: "Stop swarm",
      destructive: true,
      onConfirm: () => { swarmStop(); },
    });
  },
  // Per-child stop (P3): cancel ONE child while the parent run continues.
  // The child is a real session with its own active supervised run, so the
  // session-scoped oxloop cancel route reaches it; the orchestrator's flow
  // controller treats the slot as freed and the digest reports the child as
  // cancelled. No confirm — stopping a child is cheap and scoped, unlike
  // stopping the whole swarm.
  async "stop-child"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId || !isUuid(sessionId)) return;
    try {
      await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop/cancel`, {
        method: "POST",
        body: {},
      });
      showToast("Child stopped — the swarm run continues.", "info");
    } catch (error) {
      showToast(error?.message || "Couldn't stop the child.", "warn");
    }
  },
  // Dismiss the post-completion summary card. Clears state.swarm for the
  // active session so the banner disappears; the run's results remain in the
  // transcript history.
  "dismiss-swarm"() {
    clearSwarm(state.selectedSessionId);
    requestRender();
  },
  "toggle-swarm-activity"() {
    return toggleDelegationWindow();
  },
  // The chat-run strip's "Details" link: the same window, a distinct action so
  // a locator (or a drill) naming one control never resolves two.
  "toggle-delegation-window"({ target }) {
    return toggleDelegationWindow(target);
  },
  // Hide the transcript strip. The mirror survives, so the delegation window
  // stays reachable and the children's transcripts stay on their sessions; a
  // new child brings the strip back.
  "retry-delegations"() {
    requestRender();
    return refreshDelegations(state.selectedSessionId);
  },
  "dismiss-chat-subagents"() {
    dismissChatSubagentsStrip(state.selectedSessionId);
    requestRender();
  },
  // Run view (delegation mode): the Run/Transcript tab switch. Records the
  // operator's choice for THIS delegation instance (state/run-view.js); a
  // fresh delegation re-defaults to the run view.
  "set-run-view-tab"({ target }) {
    setRunViewTab(state.selectedSessionId, target.dataset.tab);
    requestRender();
  },
  // §6 UI-2: a clamped wave-channel note expands in place on click (and
  // collapses on a second click). Deliberately DOM-local — the clamp is the
  // default reading state, and a re-render resets to it.
  "toggle-board-note"({ target }) {
    const note = target.closest(".swarm-board-note");
    if (!note) return;
    note.classList.toggle("swarm-board-note--expanded");
  },
  // Post the operator's note onto the live wave board(s) — the lightweight
  // mid-wave control: no transcript append, no planner turn. The gateway
  // echoes each landing as a `swarm.wave_note` SSE frame which folds the
  // note into the feed, so success needs no local state mutation; the input
  // clears only on a confirmed post so a failed send keeps the draft.
  async "post-wave-note"({ target }) {
    const input = target.closest(".swarm-board-composer")?.querySelector("input");
    const message = (input?.value || "").trim();
    if (!message) return;
    input.disabled = true;
    target.disabled = true;
    const posted = await postWaveNote(message);
    input.disabled = false;
    target.disabled = false;
    if (posted) {
      input.value = "";
    } else if (!state.error) {
      // `posted: false` (no live wave) is not an exception — say so inline.
      showToast("No live wave to receive the note — it was not posted.", "warn");
    }
    requestRender();
  },
  // Expand/collapse a completed or failed child card. Lazy-loads the child's
  // flight receipt on expand (managed in state/swarm.js); collapse drops the
  // cached state.
  "toggle-expand-child"({ target }) {
    const wave = target.dataset.wave;
    const child = Number(target.dataset.child);
    if (!wave || !Number.isFinite(child)) return;
    toggleChildExpand(wave, child, target.dataset.source);
  },
  // Re-fetch a failed child receipt from the inline Retry button (mirrors the
  // scorecard's retry-receipt). The row stays expanded; only the fetch re-runs.
  "retry-child-receipt"({ target }) {
    const wave = target.dataset.wave;
    const child = Number(target.dataset.child);
    if (!wave || !Number.isFinite(child)) return;
    retryChildReceipt(wave, child, target.dataset.source);
  },
  // Dismiss the empty-state swarm nudge. Persists so it doesn't reappear.
  "dismiss-swarm-nudge"() {
    localStorage.setItem("oxagent.swarmNudgeDismissed", "true");
    requestRender();
  },
  // Resolve a child approval from the parent swarm surface (P5.12). Routes
  // the decision to the child's own session — NOT the parent — because the
  // approval broker is per-session. The data-session attribute carries the
  // child session id (set by the render layer from the activity event's
  // swarm.child_session_id).
  //
  // SECURITY: childSession originates from the activity stream (attacker-
  // influenceable via a compromised child or prompt injection) and is
  // interpolated into a URL path. Validate it is a canonical UUID before use
  // and encodeURIComponent it regardless, so a path-traversal payload can't
  // retarget the approval onto an unrelated session. See AUDIT_REPORT.md [P1].
  "resolve-child-approval"({ target }) {
    const childSession = target.dataset.session;
    const approvalId = target.dataset.approval;
    const approved = target.dataset.approved === "true";
    if (!childSession || !approvalId) return;
    if (!isUuid(childSession)) return;
    mutate(() =>
      gateway(`/api/v1/sessions/${encodeURIComponent(childSession)}/oxloop/approvals/${encodeURIComponent(approvalId)}`, {
        method: "POST",
        body: { approved, resolved_by: "tauri-swarm" },
      }),
    );
  },
  // Load a saved Crew from the modal's chip row — applies the whole snapshot
  // to this session's dials and re-opens the modal so the form shows it.
  "crew-load"({ target }) {
    const crew = (state.swarmCrews || []).find((c) => c.id === target.dataset.crewId);
    if (crew) applyCrew(crew, { reopenModal: true });
  },
  // Delete a Crew (confirmed). The list refreshes and the modal re-renders
  // with the chip gone.
  "crew-delete"({ target }) {
    const crewId = target.dataset.crewId;
    const crew = (state.swarmCrews || []).find((c) => c.id === crewId);
    if (!crew) return;
    confirmModal({
      title: `Delete Crew “${crew.name}”?`,
      message: "The saved roster, thinking levels, and launch dials are removed. Sessions already configured with them keep their current settings.",
      confirmLabel: "Delete Crew",
      destructive: true,
      onConfirm: async () => {
        try {
          await deleteSwarmCrew(crewId);
          await refreshSwarmCrews();
          swarmSettingsModal();
        } catch (error) {
          showToast(`Couldn't delete the Crew: ${error?.message || error}`, "error");
        }
      },
    });
  },
  // Save the modal's current settings as a named Crew. Saving under an
  // existing name confirms first — the gateway upserts by name, so the
  // confirm is the only guard against a silent overwrite.
  "crew-save"({ target }) {
    const id = state.selectedSessionId;
    if (!id) return;
    const input = target.closest('[data-form="swarm-settings"]')?.querySelector('input[name="crew_name"]');
    const name = (input?.value || "").trim();
    if (!name) {
      showToast("Name the Crew first.", "warn");
      input?.focus();
      return;
    }
    const payload = crewPayloadForSession(id);
    const doSave = async () => {
      try {
        await saveSwarmCrew(name, payload);
        await refreshSwarmCrews();
        showToast(`Crew “${name}” saved.`, "good");
        swarmSettingsModal();
      } catch (error) {
        showToast(`Couldn't save the Crew: ${error?.message || error}`, "error");
      }
    };
    if ((state.swarmCrews || []).some((crew) => crew.name === name)) {
      confirmModal({
        title: `Replace Crew “${name}”?`,
        message: "A Crew with this name already exists. Saving replaces its stored roster, thinking levels, and launch dials.",
        confirmLabel: "Replace Crew",
        destructive: true,
        onConfirm: doSave,
      });
      return;
    }
    doSave();
  },
};

// Sending a swarm goal goes through the shared `send-message` form (see
// sessions.js), which branches on the Agents state to call launchSwarm instead of
// streamSend. The one dedicated submit is the Workers modal: worker count
// + approval mode stay per-session localStorage dials, while the roster
// (checked Small Brains + thinking levels) PATCHes the server-side
// `oxagent.grug_roster` for the selected session — the same source the
// Agents pill and every `grug_agent` call read. No session selected keeps
// the legacy localStorage write (launch-time one-off override).
export const submits = {
  async "swarm-child-clock"({ form }) {
    const seconds = Math.round(Number(form.elements.child_wall_clock_minutes.value) * 60);
    if (!Number.isSafeInteger(seconds) || seconds < 1 || seconds > 31_536_000) {
      showToast("Enter a child time limit between 1 second and 365 days.", "warn");
      return;
    }
    try {
      state.swarmConfig = await gateway("/api/v1/swarm-settings", {
        method: "PATCH", body: { child_wall_clock_seconds: seconds },
      });
      showToast("Saved the child time limit for new runs.", "good");
    } catch (error) {
      showToast(error?.message || "Couldn't save the child time limit.", "warn");
    }
  },
  async "swarm-settings"({ form }) {
    const id = state.selectedSessionId;
    const workers = Number(form.elements.worker_count?.value);
    const policy = form.elements.approval_policy?.value;
    if (Number.isFinite(workers)) setSwarmWorkerCount(workers, id);
    if (policy) setSwarmApprovalPolicy(policy, id);
    // The worker roster: every checked Small Brain. An all-unchecked save is
    // rejected — a delegation run with no eligible workers can't do anything
    // (the readiness strip would show "0 of N" with no way to fix it inline).
    const checked = [...form.querySelectorAll('input[name="swarm-worker"]:checked')]
      .map((box) => box.value)
      .filter(Boolean);
    if (checked.length) {
      setSwarmWorkerRoster(checked, id);
    } else if (form.querySelector('input[name="swarm-worker"]')) {
      showToast("Keep at least one Small Brain checked for delegation.", "warn");
      return;
    }
    // Thinking levels from the form's selects ("" = profile default = no key).
    const levels = {};
    for (const select of form.querySelectorAll("select.swarm-worker-thinking")) {
      const workerId = select.dataset.worker;
      if (workerId && select.value) levels[workerId] = select.value;
    }
    if (id) {
      try {
        // Per-axis merge PATCH: an all-checked roster stores nothing (empty
        // array clears the axis — future Small Brains join by default); a
        // subset stores exactly the eligible members. The response is the
        // authoritative payload for the mirror.
        const payload = await patchGrugRoster(id, {
          workers: checked.length && checked.length < (form.querySelectorAll('input[name="swarm-worker"]').length)
            ? checked
            : [],
          worker_reasoning: levels,
        });
        if (payload) setGrugRosterMirror(id, payload);
      } catch (error) {
        showToast(error?.message || "Couldn't save the roster.", "warn");
        return;
      }
    }
    // Sibling communication is gateway config, not per-session: PATCH only
    // when the toggle moved, then refresh the cached snapshot.
    if (!(await persistChildChannel(form.elements.child_channel?.checked ?? true))) return;
    if (!(await persistMaxIterations(form.elements.swarm_max_iterations?.value))) return;
    closeModal();
  },
};

/// PATCH the session's `oxagent.grug_roster.surface` (per-axis merge — saved
/// workers and thinking levels stay untouched) with an optimistic mirror
/// update; the server response is authoritative on success. Resolves true on
/// a saved surface, false on a failed PATCH.
async function patchGrugSurface(sessionId, value) {
  const previous = grugRosterMirror(sessionId);
  setGrugRosterMirror(sessionId, { ...(previous || {}), surface: value });
  try {
    const payload = await patchGrugRoster(sessionId, { surface: value });
    if (payload) {
      // The server response is authoritative; `surface` is restated because
      // the mirror's shape needs it even if a payload omits it.
      setGrugRosterMirror(sessionId, {
        ...(previous || {}),
        ...payload,
        surface: payload.surface || value,
      });
    }
    return true;
  } catch (error) {
    if (previous) setGrugRosterMirror(sessionId, previous);
    showToast(error?.message || "Couldn't save the Agents setting.", "warn");
    return false;
  }
}

/// PATCH the gateway's wave-channel config when it moved (shared by the
/// modal submit and Crew load). Resolves false on a failed PATCH — callers
/// decide whether that blocks them.
async function persistChildChannel(want) {
  const have = state.swarmConfig?.child_channel !== false;
  if (want === have) return true;
  try {
    state.swarmConfig = await gateway("/api/v1/swarm-settings", {
      method: "PATCH",
      body: { child_channel: want },
    });
    showToast(want
      ? "Sibling communication on — children share a wave channel."
      : "Sibling communication off — children run fully independent.", "info");
    return true;
  } catch {
    showToast("Couldn't save the wave-channel setting.", "warn");
    return false;
  }
}

/// PATCH the gateway's `[swarm] max_iterations` when it moved. Blank or `0`
/// clears the override — every child then follows its worker profile's own
/// budget (the model's max turns). Resolves false on a failed PATCH.
async function persistMaxIterations(raw) {
  const parsed = Number(String(raw ?? "").trim() || 0);
  const want = Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : 0;
  const have = Number(state.swarmConfig?.max_iterations) || 0;
  if (want === have) return true;
  try {
    state.swarmConfig = await gateway("/api/v1/swarm-settings", {
      method: "PATCH",
      body: { max_iterations: want },
    });
    showToast(want
      ? `Children capped at ${want} iterations.`
      : "Children follow their model's own turn budget.", "info");
    return true;
  } catch {
    showToast("Couldn't save the child turn budget.", "warn");
    return false;
  }
}

/// Apply a saved Crew's snapshot to the session's swarm dials: roster (filtered
/// to Small Brains that still exist), per-worker thinking, worker slots,
/// approval + apply policy, child sandbox, and the wave channel.
///
/// Full-access children never arm from a Crew silently — a payload carrying
/// `child_sandbox: "full-access"` runs through the same red-state consent the
/// manual dial requires before it persists (the gateway's save-time validation
/// guarantees such a Crew also carries YOLO approval mode; both dials arm
/// together or the operator cancels).
function applyCrew(crew, { reopenModal = false } = {}) {
  const id = state.selectedSessionId;
  const payload = crew?.payload;
  if (!id || !payload) return;
  const finish = () => {
    state.swarmLoadedCrew = { ...(state.swarmLoadedCrew || {}), [id]: crew.name };
    persistChildChannel(payload.child_channel !== false);
    showToast(`Crew “${crew.name}” loaded.`, "good");
    if (reopenModal) swarmSettingsModal();
    requestRender();
  };
  const smallIds = new Set(
    providers().filter((provider) => provider.role === "small").map((provider) => provider.agent_id),
  );
  setSwarmWorkerRoster((payload.workers || []).filter((workerId) => smallIds.has(workerId)), id);
  setSwarmWorkerReasoningMap(payload.worker_reasoning || {}, id);
  const count = Number(payload.worker_count);
  if (Number.isFinite(count) && count >= 1) setSwarmWorkerCount(count, id);
  if (["prompt", "workspace", "unattended"].includes(payload.approval_policy)) {
    setSwarmApprovalPolicy(payload.approval_policy, id);
  }
  if (["agent", "manual", "pr"].includes(payload.apply_policy)) setSwarmApplyPolicy(payload.apply_policy, id);
  if (payload.child_sandbox === "full-access" && swarmChildSandbox(id) !== "full-access") {
    confirmModal({
      title: `Load “${crew.name}” with full-access children?`,
      message: `This Crew saves approval mode YOLO together with full-access children. Loading it runs every child of this session's swarm directly on the host: no sandbox, and with YOLO no per-action approvals.`,
      bodyHtml: `<ul class="full-access-grants">
        <li>Children run arbitrary executables directly on the host — no Seatbelt/bubblewrap/Landlock confinement.</li>
        <li>Host Git, SSH, and GitHub credentials are reachable from every child worktree.</li>
        <li>No per-action approvals while approval mode is YOLO — this consent is the gate.</li>
        <li>Never bypassed: gateway auth, workspace path safety, swarm_apply structural guards, operator confirms.</li>
      </ul>`,
      confirmLabel: "I understand — load the Crew",
      destructive: true,
      onConfirm: () => {
        setSwarmChildSandbox("full-access", id);
        finish();
      },
    });
    return;
  }
  setSwarmChildSandbox(payload.child_sandbox === "full-access" ? "full-access" : "", id);
  finish();
}

// Per-session child launch dials (PR #910): the Swarm Settings modal's
// "Child sandbox" and "Apply policy" selects. Selects fire change, not click
// (same reason swarm-approval-policy is wired in actions.js's change branch).
// Re-opening the settings modal after each change keeps the help copy under
// the selects live — a showModal form is a static string until re-rendered.
export function swarmApplyPolicyChange(select) {
  setSwarmApplyPolicy(select.value, state.selectedSessionId);
  swarmSettingsModal();
}

// Per-worker thinking select (Workers fieldset). Persists silently — the
// select holds focus and already shows the new value, and nothing else in the
// modal depends on the choice, so no re-render would just steal focus back.
export function swarmWorkerThinkingChange(select) {
  setSwarmWorkerReasoning(select.dataset.worker, select.value || null, state.selectedSessionId);
}

// The launch-bar Crew picker. Resets to the placeholder so the same Crew can
// be re-applied after manual tweaks.
export function crewPickerChange(select) {
  const crew = (state.swarmCrews || []).find((c) => c.id === select.value);
  select.value = "";
  if (crew) applyCrew(crew);
}

// Arming full-access children is consent-gated — the same red-state,
// grants-list confirmation the chat Full Access modal uses (P2a's "the
// desktop launch modal shows the same red-state consent"). The gateway is the
// hard gate (it 400s a full-access launch unless approval mode is YOLO); the
// consent is the operator-facing moment of enablement, recorded nowhere —
// clearing the dial reverts to the configured sandbox silently. Cancel drops
// the whole modal stack; the next open renders the persisted (unchanged)
// state, so the select can't claim an arm that was never confirmed.
export function swarmChildSandboxChange(select) {
  const id = state.selectedSessionId;
  const wanted = select.value === "full-access" ? "full-access" : "";
  if (wanted !== "full-access") {
    setSwarmChildSandbox("", id);
    swarmSettingsModal();
    return;
  }
  if (swarmChildSandbox(id) === "full-access") return;
  confirmModal({
    title: "Run swarm children with full access?",
    message: `Full-access children skip the sandbox entirely: every child of this session's swarm runs commands directly on the host with your git/SSH credentials, and — once approval mode is YOLO — without per-action approvals. Worktree isolation still separates their file edits from your tree, but a fooled child model can do anything your own shell can.`,
    bodyHtml: `<ul class="full-access-grants">
      <li>Children run arbitrary executables directly on the host — no Seatbelt/bubblewrap/Landlock confinement.</li>
      <li>Host Git, SSH, and GitHub credentials are reachable from every child worktree.</li>
      <li>No per-action approvals while approval mode is YOLO — this consent is the gate.</li>
      <li>Never bypassed: gateway auth, workspace path safety, swarm_apply structural guards, operator confirms.</li>
    </ul>`,
    confirmLabel: "I understand — enable full-access children",
    destructive: true,
    onConfirm: () => {
      setSwarmChildSandbox("full-access", id);
      swarmSettingsModal();
      showToast("Full-access children armed for this session's swarm launches.", "warn");
    },
  });
}
