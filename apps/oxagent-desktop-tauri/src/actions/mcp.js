// MCP Servers drill-down: the Settings → MCP Servers modal, the master arm
// toggle, and the per-server toggles. Every mutation PATCHes the gateway —
// which reloads its runtime generation server-side — then re-fetches the
// catalog and re-renders the open modal in place, so the view never drifts
// from the server. Click handlers receive { event, target }.

import { esc } from "../state.js";
import { loadMcpServers, setMcpEnabled, setMcpServerEnabled } from "../api.js";
import {
  beginModalLoad,
  closeModal,
  modalLoadAlive,
  mcpModal,
  showToast,
} from "../render.js";
import { pushSettingsReturnLayer } from "./_internal.js";

// The settings return layer captured when the modal opened — toggles re-render
// the modal and must keep the same Back target.
let back = "";

/// Fetch the catalog and render (or re-render) the modal.
function openMcpModal() {
  const load = beginModalLoad();
  loadMcpServers()
    .then((catalog) => {
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      mcpModal(catalog);
    })
    .catch((err) => {
      if (!modalLoadAlive(load)) return; // closed mid-load — the toast is stale news
      closeModal();
      showToast(`Couldn't load MCP servers: ${esc(String(err?.message ?? err))}`, "error");
    });
}

async function toggle(serverEnabled, name) {
  try {
    if (name) {
      await setMcpServerEnabled(name, serverEnabled);
    } else {
      await setMcpEnabled(serverEnabled);
    }
  } catch (err) {
    showToast(`MCP toggle failed: ${esc(String(err?.message ?? err))}`, "error");
  }
  // The PATCH reloads the server's generation; the re-fetch is what shows the
  // new state (a failed reload shows up here as the old state + a console).
  openMcpModal();
}

export const clicks = {
  // Settings → MCP Servers: fetch the catalog, then open the modal.
  "show-mcp"() {
    back = pushSettingsReturnLayer();
    openMcpModal();
  },
  "refresh-mcp"() {
    openMcpModal();
  },
  // The master arm switch: data-enabled "on" arms the feature.
  "toggle-mcp"({ target }) {
    toggle(target.dataset.enabled === "on", "");
  },
  // One server's kill switch: data-name carries the server, data-enabled the
  // target state.
  "toggle-mcp-server"({ target }) {
    toggle(target.dataset.enabled === "on", target.dataset.name);
  },
};

export const submits = {};
