// Agent-Skills-domain handlers: the skills entry point (show-skills), skill
// CRUD (new/show/edit/delete), import, and the skill + skill-import form
// submits. Each click handler receives { event, target, sessionId }; each
// submit receives { event, form, data, id }.

import { state, showSkillsView } from "../state.js";
import { mutate, createSkill, updateSkill, deleteSkill, importSkills, loadSkill, setSkillEnabled, refreshAll } from "../api.js";
import {
  showToast,
  confirmModal,
  closeModal,
  skillModal,
  skillViewModal,
  skillImportModal,
  pushModalLayer,
} from "../render.js";

export const clicks = {
  // Entry point to the skills view: routed from the sidebar, so it reads like a
  // view switch but belongs to the skills domain.
  "show-skills"() {
    showSkillsView();
  },
  "new-skill"() {
    skillModal(null);
  },
  "retry-skills"() {
    // Reload the supporting data (which re-fetches /api/v1/skills and clears
    // state.skillsError on success) so the Skills tab error state has a retry.
    mutate(refreshAll, async () => {}).catch(() => {});
  },
  "show-skill"({ target }) {
    const name = target.dataset.skill;
    mutate(
      async () => {
        const res = await loadSkill(name);
        // GET /skills/:name flattens the summary onto res.skill (plus enabled
        // + instructions), so spread it directly.
        skillViewModal({ ...res.skill, instructions: res.skill.instructions });
      },
      async () => {}
    );
  },
  "edit-skill"({ target }) {
    const name = target.dataset.skill;
    mutate(
      async () => {
        const res = await loadSkill(name);
        const skill = { ...res.skill, instructions: res.skill.instructions };
        // Return to the skill View (the parent modal) after the edit saves or is
        // cancelled — the #655 modal return-layer contract. The old behavior
        // opened the edit form nested over the View with no return layer, so
        // saving dropped the whole dialog back to the Skills page.
        pushModalLayer(() => skillViewModal(skill));
        skillModal(skill);
      },
      async () => {}
    );
  },
  // Toggle a skill's enabled state. The card carries the
  // scope so a shadowed copy can be toggled independently of the active one.
  "toggle-skill"({ target }) {
    const name = target.dataset.skill;
    const scope = target.dataset.scope || "";
    const enabled = target.dataset.enabled !== "false";
    const next = !enabled;
    mutate(
      () => setSkillEnabled(name, next, scope || undefined),
      async () => { await refreshAll(); }
    );
  },
  "import-skills"() {
    skillImportModal();
  },
  "delete-skill"({ target }) {
    const name = target.dataset.skill;
    confirmModal({
      title: "Delete skill?",
      message: `The “${name}” package will be permanently removed from .agents/skills.`,
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        showToast("Deleting skill…", "live");
        mutate(() => deleteSkill(name));
      },
    });
  },
};

export const submits = {
  skill({ data }) {
    const name = String(data.name || "").trim();
    // Client-side name rule mirrors the gateway's (lowercase, digits, single
    // hyphens) so a bad name fails inline with specific feedback instead of a
    // generic error banner after a full round-trip.
    if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(name)) {
      showToast("Skill name must be lowercase letters, digits, and single hyphens (e.g. my-skill).", "bad");
      return;
    }
    const triggers = String(data.triggers || "")
      .split(",")
      .map((t) => t.trim())
      .filter(Boolean);
    const body = {
      name,
      description: String(data.description || "").trim(),
      short_description: data.short_description ? String(data.short_description).trim() : null,
      when_to_use: data.when_to_use ? String(data.when_to_use).trim() : null,
      license: data.license ? String(data.license).trim() : null,
      compatibility: data.compatibility ? String(data.compatibility).trim() : null,
      triggers,
      advertise: Boolean(data.advertise),
      metadata: {},
      instructions: String(data.instructions || ""),
    };
    const existing = String(data.original_name || "");
    mutate(
      () => existing ? updateSkill(existing, body) : createSkill(body),
      async () => { closeModal(); await refreshAll(); }
    );
  },
  "skill-import"({ data }) {
    mutate(
      () => importSkills(String(data.path || "").trim(), Boolean(data.force)),
      async () => { closeModal(); await refreshAll(); }
    );
  },
};
