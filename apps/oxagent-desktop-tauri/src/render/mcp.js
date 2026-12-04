// MCP (Model Context Protocol) Servers modal: the operator surface over
// /api/v1/mcp*. Rendered from a fetched catalog snapshot — every toggle
// re-fetches and re-renders the modal in place, so state never drifts from
// the gateway (the PATCH lands through a config reload on the server side).

import { esc } from "../state.js";
import { simpleModal } from "./_internal.js";

const STATE_LABELS = {
  connected: ["ok", "connected"],
  failed: ["err", "failed"],
  disabled: ["off", "disabled"],
};

function statePill(serverState) {
  const [cls, label] = STATE_LABELS[serverState] || ["off", serverState];
  return `<span class="status-pill ${cls}">${esc(label)}</span>`;
}

/// The MCP Servers modal. `catalog` is the GET /api/v1/mcp/servers payload:
/// { enabled (master), servers: [{name, transport, state, error, tools,
/// mutation, enabled}], count }.
export function mcpModal(catalog) {
  const armed = catalog.enabled === true;
  const servers = Array.isArray(catalog.servers) ? catalog.servers : [];
  const rows = servers
    .map((server) => {
      const toolCount = Array.isArray(server.tools) ? server.tools.length : 0;
      const name = esc(server.name);
      const on = server.enabled === true;
      const toggled = on ? "Disable" : "Enable";
      const errorHtml = server.error
        ? `<div class="mcp-server-error">${esc(server.error)}</div>`
        : "";
      return `<div class="mcp-server-row">
        <div class="mcp-server-main">
          <strong>${name}</strong>
          ${statePill(server.state)}
          <span class="hint">${esc(server.transport || "")} · ${toolCount} tool${toolCount === 1 ? "" : "s"}${server.mutation ? " · mutating" : ""}</span>
        </div>
        ${errorHtml}
        <div class="mcp-server-actions">
          <button type="button" class="${on ? "" : "primary"}" data-action="toggle-mcp-server" data-name="${name}" data-enabled="${on ? "off" : "on"}">${toggled}</button>
        </div>
      </div>`;
    })
    .join("");
  const emptyHtml = armed
    ? `<p class="empty">No MCP servers configured. Add a <code>[mcp.servers.&lt;name&gt;]</code> entry to the gateway's config.toml, then reload here.</p>`
    : `<p class="empty">MCP is disarmed. Arm it, then add <code>[mcp.servers.&lt;name&gt;]</code> entries to the gateway's config.toml.</p>`;
  simpleModal(
    "MCP Servers",
    armed
      ? "External Model Context Protocol servers whose tools join the agent's surface. Toggles land through a live config reload."
      : "MCP is disarmed — no server will spawn. Arm it to connect the configured servers.",
    `<div class="form-stack">
      <div class="mcp-master-row">
        <span>MCP feature</span>
        <div class="segment-control" role="group" aria-label="MCP feature">
          <button type="button" class="${armed ? "active" : ""}" aria-pressed="${armed}" data-action="toggle-mcp" data-enabled="on">Armed</button>
          <button type="button" class="${!armed ? "active" : ""}" aria-pressed="${!armed}" data-action="toggle-mcp" data-enabled="off">Disarmed</button>
        </div>
      </div>
      ${servers.length ? rows : emptyHtml}
      <div class="button-row"><button type="button" data-action="refresh-mcp">Refresh</button><button type="button" data-action="close-modal">Close</button></div>
    </div>`,
    { back: "Back to Settings" }
  );
}
