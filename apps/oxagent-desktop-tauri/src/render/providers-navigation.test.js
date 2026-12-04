// Modal-return navigation for the Providers surface. The app has a single
// <dialog>, so "Add model" / "Add connection" / "Add one-off model"
// re-render that dialog instead of stacking a second modal. These tests walk
// through the operations end to end (real DOM clicks + form submits through the
// action handlers) and assert that saving or cancelling a nested surface
// RETURNS to the Providers list with the dialog still open — it must never
// close the whole dialog out from under "a modal inside the modal".
//
// The action listeners that dispatch data-action clicks and data-form submits
// are wired by importing ../actions.js for its side effects (same pattern as
// benchmark-authoring.test.js).

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { providerModal, closeModal, showModal, runWizardModal, autoSettingsModal } from "../render.js";

function stubGateway(routes) {
  // Routes keyed by unique path fragments, checked most-specific-first. A
  // non-matching call (fleet, info, sessions, …) resolves "{}" — the same
  // default the existing provider tests rely on.
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

// The gateway's provider-config GET (refreshAll → loadCore) after a save.
function configWith(connections, providers) {
  return { connections: connections || [], providers: providers || [] };
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  state.selectedSessionId = "";
  // Start from an empty providers catalog; each test seeds its own state.
  state.providerConfig = { connections: [], providers: [] };
});

describe("Providers modal — nested save returns to the list, never closes the dialog", () => {
  it("the rail buttons speak the operator's nouns — connection / one-off model", () => {
    // "inline" was developer vocabulary; "shared endpoint" /
    // "standalone provider" is the same mistake one level up — it asks the
    // operator to know how their provider is STORED before they can act. The
    // nouns are the two things they actually have: a connection, and a model.
    providerModal();
    const connection = document.querySelector('[data-action="new-connection"]');
    const oneOff = document.querySelector('[data-action="new-provider"]');
    expect(connection.textContent).toBe("Add connection");
    // Deliberately NOT "Add model": every connection group already carries its
    // own "Add model" link, and two identically-named buttons in one rail would
    // be its own ambiguity.
    expect(oneOff.textContent).toBe("Add one-off model");
    expect(connection.title).toMatch(/one endpoint and one API key/i);
    expect(oneOff.title).toMatch(/single model profile/i);
    // The storage shape moves to the hover title, where it is context.
    const rail = document.querySelector(".provider-list");
    expect(rail.textContent).not.toMatch(/shared endpoint|standalone provider/i);
    if (modal.open) closeModal();
  });

  it("keeps the storage vocabulary off EVERY providers surface, not just the rail", () => {
    // The rail-only version of this assertion gave false confidence: scoping a
    // negative check to one child proves nothing about the siblings. This one
    // covers the whole modal — headings, rail, form, and the titles it opens.
    // "Inline provider" is word, so it is in the pattern too.
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [
        { agent_id: "ds-pro", display_name: "DS Pro", connection: "deepseek", base_url: "https://api.deepseek.com/v1" },
        { agent_id: "local_lm", display_name: "LM Studio", base_url: "http://localhost:1234/v1" },
      ],
    };
    providerModal();
    const surface = document.querySelector("#modalContent").textContent;
    expect(surface).not.toMatch(/shared connection/i);
    expect(surface).not.toMatch(/standalone provider/i);
    expect(surface).not.toMatch(/inline provider/i);
    if (modal.open) closeModal();
  });

  it("cross-references from other surfaces point at what Providers is actually called", () => {
    // Both of these live OUTSIDE the providers modal, so -8's
    // whole-surface guard cannot cover them — and both send the operator TO
    // that modal. A link that names a surface differently from the surface's
    // own title is the same defect one hop away.
    // 1. The run wizard's no-providers banner.
    showModal("");
    closeModal();
    state.providerConfig = { connections: [], providers: [] };
    runWizardModal("oxmark-1");
    const banner = document.querySelector(".wizard-setup-banner");
    expect(banner).not.toBeNull();
    expect(banner.querySelector('[data-action="wizard-add-provider"]').textContent).toBe("+ Add model");
    // "No model providers configured" reintroduces the noun the rail shed.
    expect(banner.textContent).not.toMatch(/model providers/i);
    if (modal.open) closeModal();

    // 2. The auto-roster empty row inside Auto Settings.
    showModal("");
    closeModal();
    state.routerSettings = { available_agents: [] };
    autoSettingsModal();
    const empty = document.querySelector(".auto-roster-empty");
    expect(empty).not.toBeNull();
    expect(empty.textContent).not.toMatch(/add providers/i);
    // The action itself stays "Providers…" — that is the gear item's own name.
    expect(empty.querySelector('[data-action="providers"]').textContent).toBe("Providers…");
    if (modal.open) closeModal();
  });

  it("names the surface in the title and the action on the button", () => {
    // A modal titled "Add Provider" whose submit said "Connect Provider" asked
    // the operator to reconcile two names for one action, and "provider" was a
    // fourth noun next to connections and models. The title now names WHERE the
    // operator is — the surface, or the object being edited — and the button
    // names what it does, matching the per-connection "Add model" links the
    // rail already uses.
    providerModal();
    expect(document.querySelector("#modalTitle").textContent).toBe("Providers");
    const submit = document.querySelector('[data-form="provider"] button[type="submit"]').textContent;
    expect(submit).toBe("Add model");
    expect(/provider/i.test(submit)).toBe(false);
    // The list title must stay DISTINCT from the form's, or the nested-save
    // journey cannot tell "back at the list" from "still in the form".
    expect(document.querySelector("#modalTitle").textContent).not.toBe("Add Model Profile");
    if (modal.open) closeModal();
  });

  it("speaks the Connections/Models vocabulary in the empty state too", () => {
    // The rail's empty state is the first thing a first-run operator reads,
    // and it was still speaking the old plural noun.
    state.providerConfig = { connections: [], providers: [] };
    providerModal();
    const rail = document.querySelector(".provider-list").textContent;
    expect(rail).not.toMatch(/no saved providers/i);
    if (modal.open) closeModal();
  });

  it("heads the two lists with the operator's nouns when both shapes exist", () => {
    // "Connections" / "Models" is the regroup the operator asked for: a model
    // they already have a connection for lives under Connections, and the
    // one-offs stand alone under Models.
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [
        { agent_id: "ds-pro", display_name: "DS Pro", connection: "deepseek", base_url: "https://api.deepseek.com/v1" },
        { agent_id: "local_lm", display_name: "LM Studio", base_url: "http://localhost:1234/v1" },
      ],
    };
    providerModal();
    const headings = [...document.querySelectorAll(".provider-list-heading")].map((el) => el.textContent);
    expect(headings).toEqual(["Connections", "Models"]);
    if (modal.open) closeModal();
  });


  it("Add model → save → returns to the Providers list with the new profile shown", async () => {
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [],
    };
    // The PUT lands, and the post-save refresh returns a catalog with the new
    // profile under the connection, so the returned-to list is fresh.
    stubGateway({
      "/provider-config/providers/deepseek_flash": "{}", // the save
      "/api/v1/provider-config": configWith(
        [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
        [{ agent_id: "deepseek_flash", display_name: "DeepSeek Flash", role: "small", connection: "deepseek", model: "deepseek-flash", base_url: "https://api.deepseek.com/v1", api_key_configured: true }],
      ),
    });

    // Open the Providers modal (the "previous modal").
    providerModal();
    expect(modal.open).toBe(true);
    expect(document.querySelector('[data-action="add-model"]')).not.toBeNull();

    // Drill into the "Add model profile" form (step one: the model form).
    document.querySelector('[data-action="add-model"]').click();
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("Add Model Profile");
    const form = document.querySelector('[data-form="provider"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="display_name"]').value = "DeepSeek Flash";
    form.querySelector('[name="model"]').value = "deepseek-flash";

    // Save (step two: submit the nested form).
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    // The PUT reached the gateway…
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/provider-config/providers/deepseek_flash"))).toBe(true);
    // …and the dialog is STILL OPEN — it returned to the Providers list.
    expect(modal.open).toBe(true);
    // The returned modal is the list, not the model form.
    expect(document.querySelector("#modalTitle").textContent).not.toContain("Add Model Profile");
    // The fresh list shows the just-saved profile under the connection.
    expect(document.querySelector("#modalTitle").textContent).toBe("Providers");
    const newProfile = document.querySelector('[data-action="edit-provider"][data-agent="deepseek_flash"]');
    expect(newProfile).not.toBeNull();
    expect(newProfile.textContent).toContain("DeepSeek Flash");
    // The row carries the saved role as the small-brain mark; the word rides
    // the accessible name instead of eating the row.
    const roleMark = newProfile.closest(".provider-model").querySelector(".brain-toggle");
    expect(roleMark.classList.contains("is-small")).toBe(true);
    expect(roleMark.getAttribute("aria-label")).toContain("Small Brain");
    // …and the add-another-model affordance is reachable again.
    expect(document.querySelector('[data-action="add-model"]')).not.toBeNull();
  });

  it("Add model → × → returns to the Providers list with the dialog still open", async () => {
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [],
    };
    stubGateway({});

    providerModal();
    document.querySelector('[data-action="add-model"]').click();
    expect(document.querySelector("#modalTitle").textContent).toContain("Add Model Profile");

    // Cancel out of the nested form — no save happened, but the dialog must
    // survive and land back on the list.
    document.querySelector('[data-action="close-modal"]').click();
    await flush();
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).not.toContain("Add Model Profile");
    expect(document.querySelector('[data-action="add-model"]')).not.toBeNull();
    expect(document.querySelector('[data-action="new-connection"]')).not.toBeNull();
  });

  it("Edit profile → Add shared connection → × → returns to the SAME edit view (not the blank Add form)", async () => {
    // The return layer must preserve the edit seed: re-rendering
    // providerModal() with no arguments would collapse an in-progress EDIT
    // into the blank "Add Provider" form — the #655 class repeating one level
    // deeper (Edit Model Profile → connection → × → Add Provider).
    state.providerConfig = {
      connections: [],
      providers: [{ agent_id: "local", display_name: "Local", role: "big", is_default: true, model: "auto", base_url: "http://localhost:1234/v1" }],
    };
    stubGateway({});

    providerModal("local");
    expect(document.querySelector("#modalTitle").textContent).toContain("Edit Model Profile");

    document.querySelector('[data-action="new-connection"]').click();
    expect(document.querySelector("#modalTitle").textContent).toContain("Add Connection");

    document.querySelector('[data-action="close-modal"]').click();
    await flush();
    expect(modal.open).toBe(true);
    // The edit context survives the round-trip.
    expect(document.querySelector("#modalTitle").textContent).toContain("Edit Model Profile");
    expect(document.querySelector("#modalTitle").textContent).not.toContain("Providers");
    expect(document.querySelector('[data-action="new-connection"]')).not.toBeNull();
  });

  it("Add shared connection → save → returns to the Providers list with the new connection", async () => {
    stubGateway({
      "/provider-config/connections/local_models": "{}", // the save
      "/api/v1/provider-config": configWith(
        [{ id: "local_models", display_name: "Local Models", base_url: "http://localhost:1234/v1" }],
        [],
      ),
    });

    providerModal();
    expect(document.querySelector('[data-action="new-connection"]')).not.toBeNull();

    // Drill into the single-pane connection form.
    document.querySelector('[data-action="new-connection"]').click();
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("Add Connection");
    const form = document.querySelector('[data-form="connection"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="display_name"]').value = "Local Models";
    form.querySelector('[name="base_url"]').value = "http://localhost:1234/v1";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/provider-config/connections/local_models"))).toBe(true);
    // Returned to the Providers list, dialog still open.
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).not.toContain("Add Connection");
    expect(document.querySelector('[data-action="edit-connection"][data-connection="local_models"]')).not.toBeNull();
    expect(document.querySelector('[data-action="add-model"][data-connection="local_models"]')).not.toBeNull();
  });

  it("Add inline provider → save → returns to the Providers list with the new profile", async () => {
    stubGateway({
      "/provider-config/providers/local_lm": "{}",
      "/api/v1/provider-config": configWith(
        [],
        [{ agent_id: "local_lm", display_name: "Local LM", role: "big", base_url: "http://localhost:1234/v1", api_key_configured: false }],
      ),
    });

    providerModal();
    document.querySelector('[data-action="new-provider"]').click();
    expect(modal.open).toBe(true);
    const form = document.querySelector('[data-form="provider"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="display_name"]').value = "Local LM";
    form.querySelector('[name="base_url"]').value = "http://localhost:1234/v1";
    form.querySelector('[name="model"]').value = "qwen-4b";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).not.toContain("Add Model Profile");
    expect(document.querySelector('[data-action="edit-provider"][data-agent="local_lm"]')).not.toBeNull();
    // Standalone list: the add-another affordance is "Add one-off model" (no
    // connection groups exist to host an "Add model" button).
    expect(document.querySelector('[data-action="new-provider"]')).not.toBeNull();
    expect(document.querySelector('[data-action="new-connection"]')).not.toBeNull();
  });
});

describe("Connection form — the preset picker owns an untouched Name seed", () => {
  it("switching to the plan preset renames the seed the form opened with", () => {
    // The repro behind "I created it but don't see it": the form opens on the
    // generic endpoint preset (Name "OpenAI-compatible"); picking the ChatGPT
    // preset swapped the endpoint + sign-in row but left the stale name, so
    // the save landed as a generic row nothing in the rail identified as
    // ChatGPT. An untouched seed follows the picker.
    stubGateway({});
    providerModal();
    document.querySelector('[data-action="new-connection"]').click();
    const form = document.querySelector('[data-form="connection"]');
    expect(form).not.toBeNull();
    const preset = form.querySelector('[name="preset"]');
    expect(form.querySelector('[name="display_name"]').value).toBe("OpenAI-compatible");

    preset.value = "chatgpt_plan";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
    expect(form.querySelector('[name="display_name"]').value).toBe("ChatGPT (plan)");
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(false);
    if (modal.open) closeModal();
  });

  it("a name the operator typed survives preset switches", () => {
    stubGateway({});
    providerModal();
    document.querySelector('[data-action="new-connection"]').click();
    const form = document.querySelector('[data-form="connection"]');
    form.querySelector('[name="display_name"]').value = "My endpoints";
    const preset = form.querySelector('[name="preset"]');
    preset.value = "chatgpt_plan";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
    expect(form.querySelector('[name="display_name"]').value).toBe("My endpoints");
    if (modal.open) closeModal();
  });

  it("a plan connection carries a ChatGPT-plan badge in the rail; key connections don't", () => {
    state.providerConfig = {
      connections: [
        { id: "chatgpt_plan", display_name: "OpenAI-compatible", base_url: "https://api.openai.com/v1", auth_mode: "chatgpt_subscription" },
        { id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1", auth_mode: "api_key" },
      ],
      providers: [],
    };
    providerModal();
    const groups = document.querySelectorAll(".provider-connection-group");
    expect(groups).toHaveLength(2);
    const badges = document.querySelectorAll(".provider-connection-heading .pill.live");
    expect(badges).toHaveLength(1);
    expect(badges[0].textContent).toBe("ChatGPT plan");
    if (modal.open) closeModal();
  });

  it("the connection form's preset flips both scopes — auth follows the provider type", () => {
    // The reverse flip: once a connection sat on the plan sign-in there was
    // no UI path back to key auth — every keyed save 400'd forever against
    // the server's keyed-subscription refusal. The preset select must move
    // BOTH directions, including the connection form's endpoint_key scope.
    stubGateway({});
    providerModal();
    document.querySelector('[data-action="new-connection"]').click();
    const form = document.querySelector('[data-form="connection"]');
    const preset = form.querySelector('[name="preset"]');
    expect(form.querySelector('[data-auth-scope="endpoint_key"]').hidden).toBe(false);
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(true);
    preset.value = "chatgpt_plan";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
    expect(form.querySelector('[data-auth-scope="endpoint_key"]').hidden).toBe(true);
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(false);
    preset.value = "openai";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
    expect(form.querySelector('[data-auth-scope="endpoint_key"]').hidden).toBe(false);
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(true);
    if (modal.open) closeModal();
  });
});

describe("Providers modal — top-level close still dismisses the dialog", () => {
  it("closing the Providers modal itself (no nested surface) fully closes the dialog", async () => {
    stubGateway({});
    providerModal();
    expect(modal.open).toBe(true);
    document.querySelector('[data-action="close-modal"]').click();
    expect(modal.open).toBe(false);
  });
});
