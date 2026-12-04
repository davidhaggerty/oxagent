// Tests for the New Project modal (actions/sessions.js): rendering, the
// existing-folder / create-new-folder radio switch, the native picker
// interaction, the live resolved-path preview, the submit empty-path guard,
// and the modal-close lifecycle (projectModalState cleared via the registered
// on-close hook so stale state can't bleed into a later reopen).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { projectModal, setProjectModalField, resetProjectModalState } from "./sessions.js";
import { closeModal } from "../render.js";

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  // Default: any gateway_request returns empty-but-valid JSON.
  invokeMock.mockResolvedValue("{}");
  state.info = { workspace: "/Users/me/OxAgent/workspaces" };
  state.sessions = [];
  state.selectedSessionId = null;
  state.threadGroupMode = "provider";
  resetProjectModalState();
  closeModal();
});

describe("New Project defaults to the projects root", () => {
  it("prefers projects_root over the scratch workspace", () => {
    // Real projects belong under the operator's own tree; the configured
    // workspace is the scratch root that holds ephemeral thread folders.
    state.info = {
      workspace: "/Users/me/OxAgent/workspaces",
      projects_root: "/Users/me/Developer",
    };
    const button = document.createElement("button");
    button.dataset.action = "create-project";
    document.body.appendChild(button);
    button.click();
    setProjectModalField("newFolderName", "my-app");
    expect(document.querySelector('[name="project_root"]').value).toBe(
      "/Users/me/Developer/my-app",
    );
    button.remove();
  });

  it("falls back to the workspace when the gateway reports no projects root", () => {
    state.info = { workspace: "/Users/me/OxAgent/workspaces" };
    const button = document.createElement("button");
    button.dataset.action = "create-project";
    document.body.appendChild(button);
    button.click();
    setProjectModalField("newFolderName", "my-app");
    expect(document.querySelector('[name="project_root"]').value).toBe(
      "/Users/me/OxAgent/workspaces/my-app",
    );
    button.remove();
  });
});

describe("projectModal — rendering", () => {
  it("opens with 'create new folder' as the default mode and a disabled submit", () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    const form = document.querySelector('#modal form[data-form="create-project"]');
    expect(form).not.toBeNull();
    const createNew = form.querySelector('input[data-action="project-mode-new"]');
    expect(createNew.checked).toBe(true);
    // No folder name yet → submit disabled, preview asks for a name.
    expect(form.querySelector('button[type="submit"]').disabled).toBe(true);
    expect(form.querySelector(".project-resolved-path").textContent).toMatch(/enter a folder name/);
  });

  it("shows a resolved-path preview when an existing folder is chosen", () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    // Simulate the picker returning a path by poking the modal's click handler.
    invokeMock.mockResolvedValueOnce("/Users/me/code/repo");
    document.querySelector('#modal button[data-action="project-pick-folder"]').click();
    // The pick handler is async; let it settle via a microtask.
    return Promise.resolve().then(() => {
      const form = document.querySelector('#modal form[data-form="create-project"]');
      const hidden = form.querySelector('input[name="project_root"]');
      expect(hidden.value).toBe("/Users/me/code/repo");
      expect(form.querySelector('button[type="submit"]').disabled).toBe(false);
      // Existing mode BINDS — nothing is created, so the preview must not
      // claim it will be ("Will use", not "Will create"; the hidden
      // create_project_root field carries the truth).
      expect(form.querySelector(".project-resolved-path").textContent).toMatch(/^Will use \/Users\/me\/code\/repo$/);
      expect(form.querySelector('input[name="create_project_root"]').value).toBe("false");
    });
  });
});

describe("projectModal — mode switching", () => {
  it("switches to 'create new folder' mode and disables the existing-folder name field", () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    document.querySelector('#modal input[data-action="project-mode-new"]').click();
    const form = document.querySelector('#modal form[data-form="create-project"]');
    // The new-folder name input is enabled; the resolved path is still empty
    // (no name typed yet) so submit stays disabled.
    expect(form.querySelector('input[data-input="project-new-name"]').disabled).toBe(false);
    expect(form.querySelector('button[type="submit"]').disabled).toBe(true);
  });

  it("resolves the new-folder path under the default workspace as the name is typed", () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    document.querySelector('#modal input[data-action="project-mode-new"]').click();
    setProjectModalField("newFolderName", "my-new-project");
    const form = document.querySelector('#modal form[data-form="create-project"]');
    const hidden = form.querySelector('input[name="project_root"]');
    expect(hidden.value).toBe("/Users/me/OxAgent/workspaces/my-new-project");
    // create_project_root hidden field is "true" in new-folder mode.
    expect(form.querySelector('input[name="create_project_root"]').value).toBe("true");
    expect(form.querySelector('button[type="submit"]').disabled).toBe(false);
  });
});

describe("projectModal — picker cancel", () => {
  it("leaves the resolved path empty when the picker returns null (cancelled)", async () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    invokeMock.mockResolvedValueOnce(null); // picker cancelled
    document.querySelector('#modal button[data-action="project-pick-folder"]').click();
    await Promise.resolve();
    const form = document.querySelector('#modal form[data-form="create-project"]');
    expect(form.querySelector('input[name="project_root"]').value).toBe("");
    expect(form.querySelector('button[type="submit"]').disabled).toBe(true);
  });
});

describe("projectModal — empty-state.info graceful handling", () => {
  it("renders with an empty default workspace and keeps submit disabled in new-folder mode", () => {
    // state.info not loaded yet — projectModal falls back to "".
    projectModal({ defaultWorkspace: "" });
    document.querySelector('#modal input[data-action="project-mode-new"]').click();
    setProjectModalField("newFolderName", "whatever");
    const form = document.querySelector('#modal form[data-form="create-project"]');
    // No base workspace → resolved path stays empty → submit disabled.
    expect(form.querySelector('input[name="project_root"]').value).toBe("");
    expect(form.querySelector('button[type="submit"]').disabled).toBe(true);
  });
});

describe("projectModal — lifecycle (close clears working state)", () => {
  it("clears projectModalState on closeModal so a reopen starts fresh", () => {
    projectModal({ defaultWorkspace: state.info.workspace });
    // Populate some working state.
    document.querySelector('#modal input[data-action="project-mode-new"]').click();
    setProjectModalField("newFolderName", "stale-name");
    // Close the modal (the registered on-close hook fires resetProjectModalState).
    closeModal();
    // Reopen — the modal should start fresh in 'create new folder' mode, not carry
    // 'stale-name' over.
    projectModal({ defaultWorkspace: state.info.workspace });
    const form = document.querySelector('#modal form[data-form="create-project"]');
    expect(form.querySelector('input[data-action="project-mode-new"]').checked).toBe(true);
    expect(form.querySelector('input[data-input="project-new-name"]').value).toBe("");
  });
});
