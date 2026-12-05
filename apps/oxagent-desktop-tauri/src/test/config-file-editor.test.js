// Settings → Advanced → "Config file": the raw editor for every knob that has
// no control of its own ([security] extra_child_path_dirs and friends).
//
// Two contracts this pins: the editor shows the file the gateway actually uses
// (GET /api/v1/config-file), and a save goes out as the operator's own text
// with no local rewriting — validation and application are the gateway's job.

import { describe, expect, it, beforeEach, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";

function gatewayCalls() {
  return invokeMock.mock.calls.filter((call) => call[0] === "gateway_request");
}

function gatewayRequestFor(path) {
  return gatewayCalls()
    .map((call) => call[1])
    .filter((request) => request?.path === path);
}

async function openAdvancedSettings() {
  const { settingsModal } = await import("../render/providers.js");
  state.settingsTab = "advanced";
  state.providerConfig = { providers: [], config_path: "/tmp/config.toml" };
  settingsModal();
}

const SAMPLE_CONFIG = `# my config
[agent]
model = "gpt-5"
workspace = "/Users/me/work"

[security]
extra_child_path_dirs = ["/Users/me/.local/bin"]
`;

describe("Settings → Advanced → Config file", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    document.querySelector("#modal").close();
    document.querySelector("#modalContent").innerHTML = "";
    state.configFile = null;
  });

  it("renders the live file's text in an editable field", async () => {
    state.configFile = { path: "/tmp/config.toml", contents: SAMPLE_CONFIG };
    await openAdvancedSettings();

    const form = document.querySelector('#modalContent form[data-form="config-file"]');
    expect(form).toBeTruthy();
    const editor = form.querySelector("textarea[name='contents']");
    expect(editor).toBeTruthy();
    expect(editor.value).toBe(SAMPLE_CONFIG);
    // The card names the file it writes, and promises no restart.
    expect(form.textContent).toContain("/tmp/config.toml");
    expect(form.textContent).toContain("no restart");
  });

  it("opens the editor and shows a recovery warning without hiding the rejected text", async () => {
    state.configFile = { contents: "[invalid]", warning: "Using last applied settings" };
    await openAdvancedSettings();
    const form = document.querySelector('form[data-form="config-file"]');
    expect(form.closest("details").open).toBe(true);
    expect(form.querySelector('[role="status"]').textContent).toBe(state.configFile.warning);
    expect(form.querySelector("textarea").value).toBe("[invalid]");
  });

  it("sends the operator's own text to the gateway on save", async () => {
    const { submits } = await import("../actions/shell.js");
    state.configFile = { path: "/tmp/config.toml", contents: SAMPLE_CONFIG };
    await openAdvancedSettings();

    const edited = SAMPLE_CONFIG.replace("gpt-5", "gpt-5-mini");
    await submits["config-file"]({
      data: { contents: edited },
      form: document.querySelector('#modalContent form[data-form="config-file"]'),
      event: { preventDefault() {} },
    });

    const saves = gatewayRequestFor("/api/v1/config-file").filter(
      (request) => request.method === "PUT",
    );
    expect(saves).toHaveLength(1);
    // Byte-for-byte: the gateway validates and applies; the app never reformats
    // the operator's file on the way out. The proxy carries the body as a JSON
    // string, so decode it before comparing.
    expect(JSON.parse(saves[0].body).contents).toBe(edited);
  });

  it("refuses an empty save without calling the gateway", async () => {
    const { submits } = await import("../actions/shell.js");
    state.configFile = { path: "/tmp/config.toml", contents: SAMPLE_CONFIG };
    await openAdvancedSettings();

    await submits["config-file"]({
      data: { contents: "   \n" },
      form: document.querySelector('#modalContent form[data-form="config-file"]'),
      event: { preventDefault() {} },
    });

    expect(gatewayRequestFor("/api/v1/config-file").filter((r) => r.method === "PUT")).toHaveLength(
      0,
    );
  });
});

// Keep the vitest "vi" import honest when the harness mock is disabled.
void vi;
