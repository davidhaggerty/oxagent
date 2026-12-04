// applyCodeTheme (state/core.js) — the code-syntax theme applier. Same
// contract as applyTheme/applyAccent: state + localStorage + a dataset stamp
// on <html>, run once at module init so the first paint resolves against the
// right family. The default is the oxagent set (Monokai + accent primary);
// validation doubles as the migration path — a legacy stored "ox" fails the
// registry check and resolves to the new default.

import { describe, it, expect, beforeEach } from "vitest";

const { state, applyCodeTheme } = await import("../state.js");
const { CODE_THEME_IDS } = await import("../lib/code-themes.js");

describe("applyCodeTheme", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("stamps data-code-theme and persists the choice", () => {
    applyCodeTheme("dracula");
    expect(document.documentElement.dataset.codeTheme).toBe("dracula");
    expect(localStorage.getItem("oxagent.codeTheme")).toBe("dracula");
    expect(state.codeTheme).toBe("dracula");
  });

  it("stamps the oxagent default", () => {
    expect(CODE_THEME_IDS.has("oxagent")).toBe(true);
    applyCodeTheme("oxagent");
    expect(document.documentElement.dataset.codeTheme).toBe("oxagent");
    expect(localStorage.getItem("oxagent.codeTheme")).toBe("oxagent");
    expect(state.codeTheme).toBe("oxagent");
  });

  it("migrates a legacy stored 'ox' to the oxagent default", () => {
    // Validation IS the migration: any id outside CODE_THEME_IDS resolves to
    // the default, so a legacy stored value lands on it while explicit named
    // choices are kept.
    applyCodeTheme("ox");
    expect(state.codeTheme).toBe("oxagent");
    expect(localStorage.getItem("oxagent.codeTheme")).toBe("oxagent");
    expect(document.documentElement.dataset.codeTheme).toBe("oxagent");
  });

  it("falls back to oxagent for an unknown id", () => {
    applyCodeTheme("totally-not-a-theme");
    expect(state.codeTheme).toBe("oxagent");
    expect(localStorage.getItem("oxagent.codeTheme")).toBe("oxagent");
    expect(document.documentElement.dataset.codeTheme).toBe("oxagent");
  });

  it("defaults to oxagent at module init when nothing is stored", () => {
    // state.js init reads the stored key (empty here), then applyCodeTheme()
    // runs at module init and resolves the default. The in-memory state and
    // the DOM stamp carry the init result (the beforeEach's store clear
    // wiped the persisted write, like theme.test.js's init pin).
    expect(state.codeTheme).toBe("oxagent");
    expect(document.documentElement.dataset.codeTheme).toBe("oxagent");
  });
});
