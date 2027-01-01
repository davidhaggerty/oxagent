// Consult off-switch (Settings → Advanced): the `[consult] enabled` config
// key behind a segment. Off unregisters the `consult` tool for new runs; the
// switch stays readable while off so the operator can turn it back on. The
// gateway reloads the generation on PATCH, so the modal re-renders from the
// saved state, never from the click.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import { clicks } from "../actions/shell.js";

const button = (mode) =>
  modal.querySelector(`[data-action="set-consult-enabled"][data-enabled="${mode}"]`);

beforeEach(() => {
  invokeMock.mockReset();
  document.querySelector("#modalContent").innerHTML = "";
  if (modal.open) modal.close();
  state.settingsTab = "advanced";
  state.consultSettings = { enabled: true };
  state.toasts = [];
});

describe("Consult settings toggle", () => {
  it("renders the switch from the gateway payload", async () => {
    const { settingsModal } = await import("./providers.js");
    settingsModal();
    expect(button("on").getAttribute("aria-pressed")).toBe("true");
    expect(button("off").getAttribute("aria-pressed")).toBe("false");
  });

  it("PATCHes the enabled flag and re-renders from the response", async () => {
    const { settingsModal } = await import("./providers.js");
    settingsModal();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ enabled: false }) });
    await clicks["set-consult-enabled"]({ target: button("off") });
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({
        path: "/api/v1/consult-settings",
        method: "PATCH",
        body: JSON.stringify({ enabled: false }),
      }),
    );
    expect(state.consultSettings).toEqual({ enabled: false });
    expect(button("off").getAttribute("aria-pressed")).toBe("true");
    expect(button("on").getAttribute("aria-pressed")).toBe("false");
  });
});
