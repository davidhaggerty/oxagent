import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));

document.body.innerHTML = `
  <main id="app">
    <nav id="activityRail"></nav>
    <aside id="threadSidebar"></aside>
    <section id="chatWorkspace"></section>
    <aside id="inspectorPane"></aside>
    <aside id="operationsPanel"></aside>
    <footer id="appFooter"></footer>
  </main>
  <dialog id="modal"><div id="modalContent"></div></dialog>`;

const { state } = await import("../state.js");
const { createSkill } = await import("../api.js");
const { renderChat } = await import("../render.js");
await import("../actions.js");

describe("Skills screen", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.centerTab = "chat";
    state.viewMode = "skills";
    state.info = { workspace: "/tmp/project" };
    state.skillsError = null;
    state.skills = [{
      name: "code-review",
      description: "Review code changes",
      license: "MIT",
      compatibility: "oxagent>=0.4",
      metadata: {},
      package_hash: "sha256:1234567890abcdef",
      scope: "workspace",
      enabled: true,
      shadowed_by: null,
    }];
    document.querySelector("#modal").close();
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("renders discovered packages with their metadata", () => {
    renderChat();
    const card = document.querySelector('[data-action="show-skill"]');
    expect(card.dataset.skill).toBe("code-review");
    expect(document.querySelector("#chatWorkspace").textContent).toContain("Review code changes");
    expect(document.querySelector("#chatWorkspace").textContent).toContain("1234567890ab");
  });

  it("shows an error + Retry instead of masking a catalog load failure", () => {
    // Regression: a failed /api/v1/skills fetch left state.skills at [] which
    // rendered "No skill packages yet" — actively hiding the error. A
    // skillsError now surfaces an explicit failure with a retry.
    state.skills = [];
    state.skillsError = "gateway unreachable";
    renderChat();
    const text = document.querySelector("#chatWorkspace").textContent;
    expect(text).toContain("Couldn't load the skill catalog");
    expect(text).toContain("gateway unreachable");
    expect(text).not.toContain("No skill packages yet");
    expect(document.querySelector('[data-action="retry-skills"]')).not.toBeNull();
  });

  it("creates a package through the gateway contract", async () => {
    invokeMock.mockResolvedValue('{"skill":{"name":"new-skill"}}');
    const body = {
      name: "new-skill",
      description: "A new skill",
      metadata: {},
      instructions: "Do the work.",
    };
    await createSkill(body);
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/skills",
      method: "POST",
      body: JSON.stringify(body),
    }));
  });

  it("renders one primary (View) + a kebab, not a flat row of buttons", () => {
    renderChat();
    const card = document.querySelector('[data-context="skill"][data-skill="code-review"]');
    expect(card).not.toBeNull();
    // Exactly one primary action (View), matching run/definition cards.
    expect(card.querySelectorAll("button.primary")).toHaveLength(1);
    expect(card.querySelector('button.primary[data-action="show-skill"]')).not.toBeNull();
    // The kebab trigger is present; secondary actions live behind it.
    expect(card.querySelector('button[data-action="toggle-card-menu"][data-card="skill:workspace:code-review"]')).not.toBeNull();
    // Edit/Delete are not inline when the kebab is closed.
    expect(card.querySelector('[data-action="edit-skill"]')).toBeNull();
    expect(card.querySelector('[data-action="delete-skill"]')).toBeNull();
  });

  it("reveals Edit / Delete when the kebab opens, then deletes through the confirm modal", () => {
    renderChat();
    // Open the kebab so the secondary actions render.
    state.cardMenu = "skill:workspace:code-review";
    renderChat();
    const card = document.querySelector('[data-context="skill"][data-skill="code-review"]');
    const menu = card.querySelector(".overflow-menu[data-menu]");
    expect(menu).not.toBeNull();
    expect(menu.querySelector('[data-action="edit-skill"]')).not.toBeNull();
    // Delete lives in the open menu and dispatches the confirm modal.
    menu.querySelector('[data-action="delete-skill"]').click();
    expect(document.querySelector("#modal").open).toBe(true);
    expect(document.querySelector("#modalContent").textContent).toContain("Delete skill?");
    expect(document.querySelector("#modalContent").textContent).toContain("code-review");
  });

  it("offers View / Edit / Delete on right-click (shared context-menu parity)", () => {
    renderChat();
    const card = document.querySelector('[data-context="skill"][data-skill="code-review"]');
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const actions = [...menu.querySelectorAll("button")].map((b) => b.dataset.action);
    expect(actions).toEqual(["show-skill", "edit-skill", "delete-skill"]);
    expect(menu.querySelector('button[data-action="delete-skill"]').classList.contains("danger")).toBe(true);
  });

  it("renders an enable/disable toggle carrying the scope + state", () => {
    renderChat();
    const toggle = document.querySelector('button[data-action="toggle-skill"][data-skill="code-review"]');
    expect(toggle).not.toBeNull();
    expect(toggle.dataset.scope).toBe("workspace");
    expect(toggle.dataset.enabled).toBe("true");
    expect(toggle.getAttribute("aria-checked")).toBe("true");
  });

  it("renders a disabled, greyed card for a shadowed copy with no toggle", () => {
    state.skills = [{
      name: "code-review",
      description: "Bundled copy",
      package_hash: "sha256:abcdef",
      scope: "bundled",
      enabled: true,
      shadowed_by: "workspace",
    }];
    renderChat();
    const card = document.querySelector('[data-context="skill"][data-skill="code-review"]');
    expect(card.classList.contains("skill-card--shadowed")).toBe(true);
    // A shadowed copy shows the scope note instead of an interactive toggle.
    expect(card.querySelector('button[data-action="toggle-skill"]')).toBeNull();
    expect(card.textContent).toContain("shadowed by workspace");
    // Edit/Delete are hidden for non-workspace scopes (read-only bundled/user).
    expect(card.querySelector('[data-action="edit-skill"]')).toBeNull();
  });

  it("toggles the skill through the gateway enabled endpoint", async () => {
    const { setSkillEnabled } = await import("../api.js");
    invokeMock.mockResolvedValue('{"name":"code-review","scope":"workspace","enabled":false}');
    await setSkillEnabled("code-review", false, "workspace");
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/skills/code-review/enabled",
      method: "PATCH",
      body: JSON.stringify({ enabled: false, scope: "workspace" }),
    }));
  });
});

describe("skill create submit validation", () => {
  it("blocks an invalid name inline instead of a gateway round-trip", async () => {
    const { submits } = await import("../actions/skills.js");
    state.toasts = [];
    invokeMock.mockClear();
    // "My Skill" violates the lowercase/digits/single-hyphen name rule.
    submits.skill({
      data: {
        name: "My Skill",
        description: "A skill",
        instructions: "Do it.",
        original_name: "",
      },
    });
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.toasts.some((t) => /skill name/i.test(t.message))).toBe(true);
  });
});
