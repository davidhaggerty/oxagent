// Tests for the icon system (lib/icons.js). `icon()` fails soft — an unknown
// name returns "" — so a typo'd name in any render path ships as a silent
// blank button. These tests pin the whole catalog as non-empty SVG, the
// house wrapping (class, viewBox, currentColor, aria-hidden), and every name
// referenced by the side-panel type registry + the nav/panel surfaces.

import { describe, it, expect } from "vitest";
import { icon, fileIconNameForPath, iconCategoryForPath, isMarkdownPath } from "./icons.js";
import { SIDE_PANEL_TYPES } from "../state/side-panel.js";

describe("icon()", () => {
  it("wraps every catalog entry in the house svg shell", () => {
    // The catalog is exercised through the registry-driven names below plus
    // this explicit spot list — the fail-soft contract means a missing entry
    // can only be caught by naming it.
    const names = [
      "chat", "search", "chart-bar", "chart-line", "folder", "file", "lock",
      "rocket", "settings", "more-horizontal", "refresh", "arrow-left",
      "arrow-down", "sidebar", "caret-right", "plus", "pin", "pin-filled",
      "swarm", "fork", "terminal", "globe", "camera", "arrow-right",
      "external", "command", "pause", "play", "gauge", "back", "close",
      "check", "warning", "stop", "caret-up", "caret-down", "dot",
      "thumb-up", "thumb-down", "eraser", "shield", "brain", "chevron-down",
      "target", "checklist", "compress", "swap", "chevrons-left", "chevrons-right",
    ];
    for (const name of names) {
      const svg = icon(name);
      expect(svg, `icon("${name}") rendered empty`).not.toBe("");
      expect(svg).toContain('class="icon"');
      expect(svg).toContain('viewBox="0 0 24 24"');
      expect(svg).toContain('fill="currentColor"');
      expect(svg).toContain('aria-hidden="true"');
    }
  });

  it("returns empty for an unknown name (fail-soft contract)", () => {
    expect(icon("no-such-icon")).toBe("");
  });
});

describe("ui-refresh glyph pass", () => {
  // Glyphs added past the base catalog — the desktop-ui-refresh design §6
  // set plus the side dock's directional pair. Each must render as a real
  // SVG: a fail-soft blank here would be a silent empty button in the
  // surfaces that reference it.
  const newIcons = ["git-branch", "diff", "message-plus", "git-commit", "list-check", "chevrons-left", "chevrons-right"];
  for (const name of newIcons) {
    it(`renders "${name}" non-empty`, () => {
      const svg = icon(name);
      expect(svg).not.toBe("");
      expect(svg).toContain("<path");
    });
  }
});

describe("side-panel registry icons render", () => {
  it("every registered panel type's icon renders non-empty", () => {
    for (const [type, def] of Object.entries(SIDE_PANEL_TYPES)) {
      expect(icon(def.icon), `panel type "${type}" icon "${def.icon}" rendered empty`).not.toBe("");
    }
  });
});

describe("filetype resolution", () => {
  it("maps extensions to category glyphs and falls back to file", () => {
    expect(fileIconNameForPath("notes.md")).toBe("file-md");
    expect(fileIconNameForPath("lib.rs")).toBe("file-code");
    expect(fileIconNameForPath("data.csv")).toBe("file-data");
    expect(fileIconNameForPath("shot.png")).toBe("file-img");
    expect(fileIconNameForPath("noext")).toBe("file");
    // Config formats split out of the data category — they carry the
    // file-config glyph (and its amber tint via iconCategoryForPath).
    expect(fileIconNameForPath("oxagent.toml")).toBe("file-config");
    expect(fileIconNameForPath(".env")).toBe("file-config");
    expect(fileIconNameForPath("app.properties")).toBe("file-config");
    // yaml/json stay data: they encode data, not tool configuration.
    expect(fileIconNameForPath("compose.yaml")).toBe("file-data");
    expect(fileIconNameForPath("package-lock.json")).toBe("file-data");
  });

  it("derives the tint category from the same map as the glyph", () => {
    expect(iconCategoryForPath("notes.md")).toBe("md");
    expect(iconCategoryForPath("lib.rs")).toBe("code");
    expect(iconCategoryForPath("data.csv")).toBe("data");
    expect(iconCategoryForPath("shot.png")).toBe("img");
    expect(iconCategoryForPath("Cargo.toml")).toBe("config");
    expect(iconCategoryForPath("run.sh")).toBe("terminal");
    // text/generic/lock keep currentColor — no category class color.
    expect(iconCategoryForPath("README.txt")).toBe("generic");
    expect(iconCategoryForPath("noext")).toBe("generic");
    expect(iconCategoryForPath("Cargo.lock")).toBe("generic");
  });

  it("flags markdown paths for the picker's accent tint", () => {
    expect(isMarkdownPath("README.md")).toBe(true);
    expect(isMarkdownPath("README.txt")).toBe(false);
  });
});
