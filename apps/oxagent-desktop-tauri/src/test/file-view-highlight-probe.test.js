// The Files panel's highlighting diagnostic probe — the `data-hl-*` pair on
// `table.file-lines`, read here the way the operator's Web Inspector session
// reads it.
//
// Some files rendered plain in the Files panel while the Review tab colored the
// same file, and no test engine reproduced it, so the answer has to come out of
// the real app: the tier that produced the lines, the language they were
// highlighted as, and how many token spans survived into the rows. The values
// are read from the DOM (not from a returned report) because the render step is
// what is under suspicion — a correct report on a table that lost its spans is
// the "render dropped them" outcome, not a pass.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./_harness.js";
import { renderSidePanel } from "../render/side-panel.js";

const inspector = () => document.querySelector("#inspectorPane");

/// Cache one file and open it in the Files tab.
function openFile(file) {
  state.selectedFilePath = file.path;
  state.projectFileCache = { [file.path]: file };
  renderSidePanel();
}

function probeTable() {
  const table = inspector().querySelector("table.file-lines");
  if (!table) throw new Error("no file-lines table rendered");
  return table;
}

describe("file view highlighting probe", () => {
  beforeEach(() => {
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "explorer", type: "explorer" }];
    state.sidePanel.activeTabId = "explorer";
    state.sidePanel.floating = false;
    state.projectFileLoading = false;
    state.projectFileError = null;
  });

  it("names the whole-file tier, the language, and the surviving span count", () => {
    openFile({
      path: "src/lib.rs",
      language: "rust",
      size: 22,
      binary: false,
      truncated: false,
      content: "fn main() {\n    println!();\n}\n",
    });
    const table = probeTable();
    expect(table.dataset.hlTier).toBe("whole");
    expect(table.dataset.hlLang).toBe("rust");
    expect(Number(table.dataset.hlSpans)).toBeGreaterThan(0);
    // The probe is only meaningful paired with the tokens it counts.
    expect(inspector().innerHTML).toContain("hljs-keyword");
  });

  it("pairs a token-less grammar with zero spans at the whole-file tier", () => {
    // `text` (and anything the language map cannot resolve) highlights to
    // escaped plaintext without throwing, so the tier stays `whole` and only
    // the span count reads zero. Zero spans at `whole` is therefore "the
    // grammar produced no tokens" — the language-plumbing branch — while zero
    // spans at `escaped` is "the engine threw on this file". The operator's
    // reading of the probe depends on the two staying distinguishable.
    openFile({
      path: "notes.xyz",
      language: "text",
      size: 4,
      binary: false,
      truncated: false,
      content: "plain\n",
    });
    const table = probeTable();
    expect(table.dataset.hlSpans).toBe("0");
    expect(table.dataset.hlTier).toBe("whole");
  });

  it("reports the language the render was given, not a resolved one", () => {
    // The raw identifier is the whole point of this attribute: a `.swift` file
    // arriving with `data-hl-lang="text"` names the plumbing break, and a
    // resolved display name would hide it.
    openFile({
      path: "Sources/App.swift",
      language: "swift",
      size: 20,
      binary: false,
      truncated: false,
      content: "let x = 1\n",
    });
    expect(probeTable().dataset.hlLang).toBe("swift");
  });

  it("carries no probe on a binary placeholder", () => {
    // No table, no tier: an absent probe must read as "not a text render"
    // rather than as a healthy `whole` on a file that was never highlighted.
    openFile({ path: "archive.zip", language: "zip", size: 10, binary: true, truncated: false });
    expect(inspector().querySelector("table.file-lines")).toBeNull();
  });
});
