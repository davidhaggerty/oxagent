// The brain-role switch: the one write a model's role has, reached from the
// provider list's row marks (the composer's model picker only reports the
// worker tag — the role itself is switched where the models are listed). It is
// deliberately narrow (PATCH …/providers/:id/role) and its response is the
// whole provider-config payload, so the surfaces can flip in place instead of
// reloading everything.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse, invokeMock } from "../test/_harness.js";
import { clicks } from "./providers.js";
import { providerListButton } from "../render/providers.js";

function roleCalls() {
  return invokeMock.mock.calls.filter(([, options]) => options?.path?.includes("/role"));
}

function lastRoleCall() {
  return roleCalls().at(-1);
}

// The mark on a provider-list row, parsed from the row builder the modal
// renders — the same markup the operator clicks.
function rowToggle(profile) {
  return parse(providerListButton(profile)).querySelector('[data-action="toggle-agent-role"]');
}

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.toasts = [];
  localStorage.removeItem("oxagent.lastAgent");
});

describe("archive-provider", () => {
  function archiveButton(profile) {
    return parse(providerListButton(profile)).querySelector('[data-action="archive-provider"]');
  }

  function archiveCalls() {
    return invokeMock.mock.calls.filter(([, options]) => options?.path?.includes("/archive"));
  }

  it("PATCHes the latch and keeps the row's model string intact", async () => {
    // Archiving hides a retired model from every offer surface. What it must NOT
    // do is disturb the row's identity: the model string is what the recorded
    // runs, logs, and artifacts resolve through.
    state.providerConfig = {
      providers: [{ agent_id: "free", display_name: "Free", role: "big", model: "free-model:free" }],
      connections: [],
    };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "free", display_name: "Free", role: "big", model: "free-model:free", archived: true }],
      connections: [],
      default_agent_repaired_to: null,
    }));
    const button = archiveButton({ agent_id: "free", display_name: "Free", role: "big" });
    expect(button.dataset.archived).toBe("1");
    expect(button.textContent).toBe("Archive");

    await clicks["archive-provider"]({ target: button });

    const call = archiveCalls().at(-1);
    expect(call[1].method).toBe("PATCH");
    expect(call[1].path).toBe("/api/v1/provider-config/providers/free/archive");
    expect(JSON.parse(call[1].body)).toEqual({ archived: true });
    expect(state.providerConfig.providers[0].archived).toBe(true);
    expect(state.providerConfig.providers[0].model).toBe("free-model:free");
  });

  it("offers Unarchive on an archived row and writes the other value", async () => {
    state.providerConfig = { providers: [{ agent_id: "free", display_name: "Free", role: "big", archived: true }], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "free", display_name: "Free", role: "big", archived: false }],
      connections: [],
    }));
    const button = archiveButton({ agent_id: "free", display_name: "Free", role: "big", archived: true });
    expect(button.dataset.archived).toBe("0");
    expect(button.textContent).toBe("Unarchive");

    await clicks["archive-provider"]({ target: button });

    expect(JSON.parse(archiveCalls().at(-1)[1].body)).toEqual({ archived: false });
    expect(state.providerConfig.providers[0].archived).toBe(false);
  });

  it("names the replacement when archiving stranded the default", async () => {
    // A default left standing on a retired model would quietly point every
    // unpinned send at it, so the gateway re-pairs it — and the response carries
    // the new name rather than changing it silently.
    state.providerConfig = { providers: [{ agent_id: "free", display_name: "Free", role: "big" }], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "free", display_name: "Free", role: "big", archived: true }],
      connections: [],
      default_agent_repaired_to: "local",
    }));

    await clicks["archive-provider"]({
      target: archiveButton({ agent_id: "free", display_name: "Free", role: "big" }),
    });

    expect(JSON.stringify(state.toasts.at(-1) ?? "")).toContain("local");
  });

  it("ignores a target with no agent", async () => {
    await clicks["archive-provider"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("toggle-agent-role", () => {
  it("PATCHes the role and applies the returned provider config", async () => {
    state.providerConfig = { providers: [{ agent_id: "a", display_name: "A", role: "big" }], connections: [] };
    localStorage.setItem("oxagent.lastAgent", "a");
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "a", display_name: "A", role: "small" }],
      connections: [],
    }));
    const toggle = rowToggle({ agent_id: "a", display_name: "A", role: "big" });
    expect(toggle.dataset.role).toBe("small");

    await clicks["toggle-agent-role"]({ target: toggle });

    const call = lastRoleCall();
    expect(call[1].method).toBe("PATCH");
    expect(call[1].path).toBe("/api/v1/provider-config/providers/a/role");
    expect(JSON.parse(call[1].body)).toEqual({ role: "small" });
    // The response IS the refreshed config — no second round-trip for one word.
    expect(state.providerConfig.providers[0].role).toBe("small");
  });

  it("flips the clicked mark in place, keeping the popover open", async () => {
    state.providerConfig = { providers: [{ agent_id: "a", display_name: "A", role: "big" }], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({ providers: [], connections: [] }));
    const toggle = rowToggle({ agent_id: "a", display_name: "A", role: "big" });

    await clicks["toggle-agent-role"]({ target: toggle });

    // The button carries its own new state (an open modal is never re-rendered
    // on a state write), so the next click switches back rather than repeating
    // the same write.
    expect(toggle.classList.contains("is-small")).toBe(true);
    expect(toggle.classList.contains("is-big")).toBe(false);
    expect(toggle.dataset.role).toBe("big");
    expect(toggle.getAttribute("aria-label")).toContain("Small Brain");
    expect(toggle.title).toContain("Big Brain");

    await clicks["toggle-agent-role"]({ target: toggle });

    expect(toggle.classList.contains("is-big")).toBe(true);
    expect(toggle.dataset.role).toBe("small");
    expect(JSON.parse(lastRoleCall()[1].body)).toEqual({ role: "big" });
  });

  it("ignores a target with no agent or no role", async () => {
    await clicks["toggle-agent-role"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("archive-instead (the delete confirm's escape hatch)", () => {
  it("archives instead of deleting, and leaves no DELETE behind", async () => {
    // The delete dialog's second button: same intent as "retire this model",
    // the reversible write. A dialog that offered only Cancel or Delete would
    // make the operator back out and re-find the row to do the safe thing.
    state.providerConfig = { providers: [{ agent_id: "free", display_name: "Free", role: "big" }], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "free", display_name: "Free", role: "big", archived: true }],
      connections: [],
      default_agent_repaired_to: null,
    }));

    await clicks["archive-instead"]({ target: { dataset: { agent: "free" } } });

    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/archive"));
    expect(call[1].method).toBe("PATCH");
    expect(call[1].path).toBe("/api/v1/provider-config/providers/free/archive");
    expect(JSON.parse(call[1].body)).toEqual({ archived: true });
    expect(invokeMock.mock.calls.some(([, options]) => options?.method === "DELETE")).toBe(false);
    expect(state.providerConfig.providers[0].archived).toBe(true);
  });

  it("ignores a target with no agent", async () => {
    await clicks["archive-instead"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("archive-connection (the connection heading's wholesale control)", () => {
  function connectionArchiveCalls() {
    return invokeMock.mock.calls.filter(([, options]) =>
      options?.path?.includes("/connections/"),
    );
  }

  it("PATCHes the wholesale route, applies the payload, and counts what moved", async () => {
    // A canceled provider subscription retires every model on the connection
    // in one write. The server names the covered ids, so the toast counts
    // what moved without the client re-deriving it.
    state.providerConfig = {
      providers: [
        { agent_id: "beam", display_name: "beam-free", connection: "zen" },
        { agent_id: "deep", display_name: "deepseek", connection: "zen" },
      ],
      connections: [{ id: "zen", display_name: "OpenCode Zen", auth_mode: "api_key" }],
    };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [
        { agent_id: "beam", display_name: "beam-free", connection: "zen", archived: true },
        { agent_id: "deep", display_name: "deepseek", connection: "zen", archived: true },
      ],
      connections: [{ id: "zen", display_name: "OpenCode Zen", auth_mode: "api_key" }],
      archived_profile_ids: ["beam", "deep"],
      default_agent_repaired_to: null,
    }));

    await clicks["archive-connection"]({
      target: { dataset: { connection: "zen", archived: "1" } },
    });

    const call = connectionArchiveCalls().at(-1);
    expect(call[1].method).toBe("PATCH");
    expect(call[1].path).toBe("/api/v1/provider-config/connections/zen/archive");
    expect(JSON.parse(call[1].body)).toEqual({ archived: true });
    expect(state.providerConfig.providers.every((provider) => provider.archived)).toBe(true);
    expect(JSON.stringify(state.toasts.at(-1) ?? "")).toContain("Archived 2 models");
  });

  it("writes the other value on Restore and singularizes the count", async () => {
    state.providerConfig = { providers: [], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [],
      connections: [],
      archived_profile_ids: ["beam"],
    }));

    await clicks["archive-connection"]({
      target: { dataset: { connection: "zen", archived: "0" } },
    });

    expect(JSON.parse(connectionArchiveCalls().at(-1)[1].body)).toEqual({ archived: false });
    expect(JSON.stringify(state.toasts.at(-1) ?? "")).toContain("Restored 1 model");
  });

  it("names the replacement when the cascade stranded the default", async () => {
    state.providerConfig = { providers: [], connections: [] };
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [],
      connections: [],
      archived_profile_ids: ["zen_default"],
      default_agent_repaired_to: "local",
    }));

    await clicks["archive-connection"]({
      target: { dataset: { connection: "zen", archived: "1" } },
    });

    expect(JSON.stringify(state.toasts.at(-1) ?? "")).toContain("Default model moved to local");
  });

  it("ignores a target with no connection", async () => {
    await clicks["archive-connection"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});
