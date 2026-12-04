// Archive-modal context menu: archived rows carry
// data-context so right-click opens a thread menu with Restore/Open and a
// permanent Delete path. The delete
// flow confirms, then refreshes the archive list in place.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import { archiveModal } from "../render/modals-skills.js";
import { closeModal } from "../render/_internal.js";
import "../actions.js"; // wires contextmenu listener + delegated dispatch

const archived = [
  { session_id: "a1", title: "Old Thread", preview: "p1", updated_at: "2026-08-01T00:00:00Z" },
  { session_id: "a2", title: "Older Thread", preview: "p2", updated_at: "2026-08-02T00:00:00Z" },
];

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.archivedSessions = archived;
  state.contextMenu = null;
  state.archiveFilter = "";
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  document.querySelector("#threadContextMenu")?.remove();
});

function rightClick(el) {
  el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 20, clientY: 20, detail: 1 }));
}

describe("archive rows expose a context menu", () => {
  it("renders rows with data-context so right-click opens the thread menu", () => {
    archiveModal();
    const row = document.querySelector('[data-context="archived-thread"][data-session="a1"]');
    expect(row).not.toBeNull();
    rightClick(row);
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const labels = [...menu.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent);
    expect(labels).toEqual(["Restore Thread", "Open", "Delete Permanently"]);
  });

  it("keeps the rail thread menu unchanged", () => {
    state.selectedSessionId = "s1";
    const row = document.createElement("div");
    row.dataset.context = "thread";
    row.dataset.session = "s1";
    document.body.appendChild(row);
    rightClick(row);
    const menu = document.querySelector("#threadContextMenu");
    const labels = [...menu.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent);
    expect(labels).toContain("Rename Thread");
    expect(labels).toContain("Archive Thread");
    expect(labels).toContain("Delete Thread");
    row.remove();
  });
});

describe("permanent delete from the archive modal", () => {
  it("confirms, issues the DELETE, and refreshes the list in place", async () => {
    const deleted = [];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.method === "DELETE") {
        deleted.push(opts.path);
        return Promise.resolve({ status: 200, body: "{}" });
      }
      if (cmd === "gateway_request" && opts?.path?.includes("archived")) {
        const remaining = deleted.length ? archived.filter((s) => s.session_id !== "a1") : archived;
        return Promise.resolve({ status: 200, body: JSON.stringify({ sessions: remaining }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    // Open via the real action so the archive-modal flag is set (the delete
    // handler's in-place refresh is gated on it).
    document.body.insertAdjacentHTML("beforeend", '<button data-action="show-archive"></button>');
    document.querySelector('[data-action="show-archive"]').click();
    await vi.waitFor(() => expect(document.querySelector('[data-session="a1"]')).not.toBeNull());
    rightClick(document.querySelector('[data-context="archived-thread"][data-session="a1"]'));
    const deleteItem = [...document.querySelectorAll('#threadContextMenu [role="menuitem"]')]
      .find((b) => b.textContent.includes("Delete Permanently"));
    deleteItem.click();
    // Confirm modal → submit.
    const form = document.querySelector('form[data-form="confirm"]');
    expect(form).not.toBeNull();
    expect(document.querySelector("#modalContent").textContent).toContain("permanently deleted");
    form.requestSubmit();
    await vi.waitFor(() => {
      expect(deleted).toContain("/api/v1/sessions/a1");
      // The archive modal re-rendered without the deleted row.
      expect(document.querySelector('[data-session="a1"]')).toBeNull();
      expect(document.querySelector('[data-session="a2"]')).not.toBeNull();
    });
  });

  it("rows use classes, not inline styles, for list + actions spacing", () => {
    archiveModal();
    const list = document.querySelector(".archive-list");
    expect(list).not.toBeNull();
    expect(list.style.maxHeight).toBe("");
    const row = document.querySelector('[data-context="archived-thread"]');
    const actions = row.querySelector(".archive-row-actions");
    expect(actions).not.toBeNull();
    expect(actions.style.marginTop).toBe("");
  });

});
