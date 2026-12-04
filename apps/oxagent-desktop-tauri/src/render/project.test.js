// Tests for the project Explorer render module — explorer tree, file viewer,
// diff renderer, and artifact review (P7.7).

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderExplorerTree } from "../render.js";
import { renderSidePanel } from "./side-panel.js";

const inspector = () => document.querySelector("#inspectorPane");

/// Open the side panel on one tab — the panel-model equivalent of the old
/// inspectorKind/inspectorTab setup.
function openPanelTab(type) {
  state.sidePanel.open = true;
  state.sidePanel.tabs = [{ id: type, type }];
  state.sidePanel.activeTabId = type;
  state.sidePanel.floating = false;
}

describe("renderExplorerTree", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.projectTree = null;
    state.projectTreeLoading = false;
    state.projectTreeError = null;
    state.selectedFilePath = null;
    state.explorerExpanded = new Set();
    state.projectTreeChildren = {};
  });

  it("shows 'select a session' when no session is selected", () => {
    state.selectedSessionId = null;
    const html = renderExplorerTree();
    expect(html).toContain("Select a session");
  });

  it("shows loading state", () => {
    state.projectTreeLoading = true;
    const html = renderExplorerTree();
    expect(html).toContain("Loading");
  });

  it("shows error state with retry button", () => {
    state.projectTreeError = "Connection failed";
    const html = renderExplorerTree();
    expect(html).toContain("Connection failed");
    expect(html).toContain("Retry");
  });

  it("renders tree entries with name and status badge", () => {
    state.projectTree = {
      entries: [
        { name: "src", path: "src", kind: "dir", status: "" },
        { name: "main.rs", path: "src/main.rs", kind: "file", status: "modified" },
        { name: "new.rs", path: "src/new.rs", kind: "file", status: "untracked" },
      ],
    };
    const html = renderExplorerTree();
    expect(html).toContain("src");
    expect(html).toContain("main.rs");
    // Status badges
    expect(html).toContain("explorer-badge--modified");
    expect(html).toContain("explorer-badge--untracked");
  });

  it("gives file rows their category glyph + tint; folders stay neutral", () => {
    state.projectTree = {
      entries: [
        { name: "src", path: "src", kind: "dir", status: "" },
        { name: "main.rs", path: "src/main.rs", kind: "file", status: "" },
        { name: "Cargo.toml", path: "Cargo.toml", kind: "file", status: "" },
        { name: "plan.md", path: "docs/plan.md", kind: "file", status: "" },
      ],
    };
    const html = renderExplorerTree();
    // The category tint class rides the icon span, next to the glyph the
    // @-mention picker shows for the same path.
    expect(html).toContain('class="explorer-entry-icon icon-cat--code"');
    expect(html).toContain('class="explorer-entry-icon icon-cat--config"');
    expect(html).toContain('class="explorer-entry-icon icon-cat--md"');
    expect(html).toContain('class="icon" viewBox="0 0 24 24"');
    expect(html).not.toContain('class="explorer-entry-icon "');
  });

  it("marks selected file", () => {
    state.projectTree = {
      entries: [
        { name: "main.rs", path: "src/main.rs", kind: "file", status: "" },
      ],
    };
    state.selectedFilePath = "src/main.rs";
    const html = renderExplorerTree();
    expect(html).toContain("explorer-entry--selected");
  });

  it("marks expanded directories", () => {
    state.projectTree = {
      entries: [
        { name: "src", path: "src", kind: "dir", status: "" },
      ],
    };
    state.explorerExpanded = new Set(["src"]);
    const html = renderExplorerTree();
    expect(html).toContain("open");
  });

  // Regression: file entries must never emit aria-expanded="undefined" —
  // an invalid ARIA value. Files must omit the attribute entirely; only
  // directories carry it.
  it("does not emit aria-expanded on file entries", () => {
    state.projectTree = {
      entries: [
        { name: "src", path: "src", kind: "dir", status: "" },
        { name: "main.rs", path: "src/main.rs", kind: "file", status: "" },
      ],
    };
    const html = renderExplorerTree();
    expect(html).not.toContain('aria-expanded="undefined"');
    // The file line must not carry aria-expanded at all.
    const fileLine = html.split("\n").find((l) => l.includes("main.rs"));
    // Walk back to the enclosing treeitem div (the file line is the button).
    const treeitemWithFile = html.match(/<div class="explorer-entry[^"]*" role="treeitem"[^>]*>\s*<button[^>]*data-action="select-explorer-file"/);
    expect(treeitemWithFile).not.toBeNull();
    expect(treeitemWithFile[0]).not.toContain("aria-expanded");
  });

  it("sets aria-expanded=true on expanded directories", () => {
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src"]);
    const html = renderExplorerTree();
    expect(html).toContain('aria-expanded="true"');
  });

  it("renders cached children indented beneath an expanded directory", () => {
    // Regression: an expanded dir with cached children renders them indented
    // (deeper padding-left) beneath it. A flat renderer that never fetches
    // children shows nothing on expand.
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src"]);
    state.projectTreeChildren = {
      src: [
        { name: "lib.rs", path: "src/lib.rs", kind: "file", status: "modified" },
        { name: "main.rs", path: "src/main.rs", kind: "file", status: "" },
      ],
    };
    const html = renderExplorerTree();
    // The directory and both children render.
    expect(html).toContain("src");
    expect(html).toContain("lib.rs");
    expect(html).toContain("main.rs");
    // Children are indented deeper than the directory: the dir's button has
    // padding-left:12px (depth 0), children have padding-left:26px (depth 1).
    // The padding-left is on the <button> (data-action), not the <div> wrapper.
    const dirBtn = html.match(/<button[^>]*data-action="toggle-explorer-dir"[^>]*data-path="src"[^>]*>/);
    expect(dirBtn[0]).toContain("padding-left:12px");
    const childBtn = html.match(/<button[^>]*data-action="select-explorer-file"[^>]*data-path="src\/lib\.rs"[^>]*>/);
    expect(childBtn[0]).toContain("padding-left:26px");
  });

  it("renders a loading placeholder for an expanded directory without cached children", () => {
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src"]);
    // projectTreeChildren has no entry for "src" — fetch in flight.
    const html = renderExplorerTree();
    expect(html).toContain("Loading");
    expect(html).toContain("explorer-entry--loading");
  });

  it("does not render children for a collapsed directory", () => {
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    // Not expanded — children should not render even if cached.
    state.projectTreeChildren = {
      src: [{ name: "lib.rs", path: "src/lib.rs", kind: "file", status: "" }],
    };
    const html = renderExplorerTree();
    expect(html).not.toContain("lib.rs");
  });

  it("recurses into nested expanded directories", () => {
    // src/ → tests/ → integration.rs: two levels of expansion.
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src", "src/tests"]);
    state.projectTreeChildren = {
      src: [{ name: "tests", path: "src/tests", kind: "dir", status: "" }],
      "src/tests": [{ name: "integration.rs", path: "src/tests/integration.rs", kind: "file", status: "" }],
    };
    const html = renderExplorerTree();
    expect(html).toContain("integration.rs");
    // Grandchild is depth 2 → padding-left:40px (12 + 2*14), on the <button>.
    const grandchildBtn = html.match(/<button[^>]*data-path="src\/tests\/integration\.rs"[^>]*>/);
    expect(grandchildBtn[0]).toContain("padding-left:40px");
  });

  it("renders an 'Empty' placeholder for an expanded directory with no children", () => {
    state.projectTree = {
      entries: [{ name: "empty", path: "empty", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["empty"]);
    state.projectTreeChildren = { empty: [] };
    const html = renderExplorerTree();
    expect(html).toContain("explorer-entry--empty");
    expect(html).toContain("Empty");
  });

  it("does not infinite-loop on a symlink cycle (duplicate path guard)", () => {
    // A pathological gateway response where a child's path matches an
    // ancestor's (symlink cycle) must not recurse until the stack overflows.
    state.projectTree = {
      entries: [{ name: "loop", path: "loop", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["loop"]);
    // The dir's child is itself — a cycle.
    state.projectTreeChildren = { loop: [{ name: "loop", path: "loop", kind: "dir", status: "" }] };
    const html = renderExplorerTree();
    // Renders without throwing; the cycle entry is skipped (visited guard).
    expect(html).toContain("loop");
  });

  it("shows the failure message as visible text on a dir-expand error row", () => {
    // The error button is disabled, so its title tooltip is browser-suppressed
    // — the message must render as text in the tree, indented to the entry
    // name, with the full message still available on the span's title.
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src"]);
    state.projectTreeChildren = {
      src: { error: "Failed to list /repo/src: gateway timeout" },
    };
    const html = renderExplorerTree();
    expect(html).toContain("explorer-entry--error");
    const msg = html.match(/<span class="explorer-entry-error-msg"[^>]*title="([^"]*)"[^>]*>([^<]*)<\/span>/);
    expect(msg).not.toBeNull();
    // Visible text carries the reason; the title carries the same full message.
    expect(msg[2]).toContain("gateway timeout");
    expect(msg[1]).toContain("Failed to list /repo/src: gateway timeout");
    // The message indents under the entry name (icon 13px + 6px gap + indent).
    expect(html).toContain('class="explorer-entry-error-msg" style="padding-left:45px"');
  });

  it("renders no error-message span on a plain loading row", () => {
    state.projectTree = {
      entries: [{ name: "src", path: "src", kind: "dir", status: "" }],
    };
    state.explorerExpanded = new Set(["src"]);
    const html = renderExplorerTree();
    expect(html).toContain("explorer-entry--loading");
    expect(html).not.toContain("explorer-entry-error-msg");
  });
});

describe("side panel Review tab — diff viewer", () => {
  beforeEach(() => {
    openPanelTab("review");
    state.selectedFilePath = "src/main.rs";
    state.projectDiffCache = {};
    state.projectDiffLoading = false;
    state.projectDiffError = null;
    state.diffViewMode = "unified";
  });

  it("renders unified diff with add/delete lines", () => {
    // Fixture uses the gateway's real field names: DiffFile carries old_path/
    // new_path/kind/hunks (no per-file stats — those are computed from hunks),
    // and DiffLine carries old_line_no/new_line_no (not old_lineno/new_lineno).
    state.projectDiffCache = {
      "src/main.rs": {
        files: [{
          old_path: "src/main.rs",
          new_path: "src/main.rs",
          kind: "modified",
          hunks: [{
            header: "@@ -1,3 +1,4 @@",
            lines: [
              { kind: "context", old_line_no: 1, new_line_no: 1, content: "fn main() {" },
              { kind: "delete", old_line_no: 2, new_line_no: null, content: "    println!(\"old\");" },
              { kind: "add", old_line_no: null, new_line_no: 2, content: "    println!(\"new\");" },
              { kind: "add", old_line_no: null, new_line_no: 3, content: "    println!(\"world\");" },
              { kind: "context", old_line_no: 3, new_line_no: 4, content: "}" },
            ],
          }],
        }],
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    // File header — path read from new_path (falls back to old_path).
    expect(html).toContain("src/main.rs");
    // Stats — computed by folding hunk lines (2 adds, 1 delete), not read off
    // the file object (the gateway doesn't send per-file stats).
    expect(html).toContain("+2");
    expect(html).toContain("-1");
    // Hunk header
    expect(html).toContain("@@ -1,3 +1,4 @@");
    // Unified mode: diff-line--add / diff-line--delete classes present.
    expect(html).toContain("diff-line--add");
    expect(html).toContain("diff-line--delete");
    // Unified line numbers render (the old code read the wrong field name and
    // left the gutter blank against real data).
    expect(html).toContain("diff-line-old");
    expect(html).toContain("diff-line-new");
  });

  it("renders split mode with paired cells", () => {
    state.diffViewMode = "split";
    state.projectDiffCache = {
      "src/main.rs": {
        files: [{
          old_path: "src/main.rs",
          new_path: "src/main.rs",
          kind: "modified",
          hunks: [{
            header: "@@ -1,2 +1,2 @@",
            lines: [
              { kind: "delete", old_line_no: 1, new_line_no: null, content: "old line" },
              { kind: "add", old_line_no: null, new_line_no: 1, content: "new line" },
            ],
          }],
        }],
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    // Split mode class
    expect(html).toContain("diff-viewer--split");
    // Paired cells
    expect(html).toContain("diff-cell--delete");
    expect(html).toContain("diff-cell--add");
  });

  it("shows 'no changes' for empty diff", () => {
    state.projectDiffCache = {
      "src/main.rs": { files: [] },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("No changes");
  });

  it("the panel close button reads as a word, not a glyph", () => {
    // The panel's verbs are text now: an icon cluster of similar rectangles
    // read as one control repeated three times, and a bare × beside the tab
    // strip's own × could not say whether it closed the tab or the panel.
    renderSidePanel();
    const close = inspector().querySelector('[data-action="close-side-panel"]');
    expect(close).not.toBeNull();
    expect(close.textContent.trim()).toBe("Close");
    expect(close.getAttribute("title")).toContain("Close the panel");
    expect(close.querySelector("svg")).toBeNull();
  });

  it("the panel float button is a word too, and names its effect", () => {
    renderSidePanel();
    const float = inspector().querySelector('[data-action="float-panel"]');
    expect(float).not.toBeNull();
    expect(float.textContent.trim()).toBe("Float");
    expect(float.querySelector("svg")).toBeNull();
  });

  it("falls back to old_path and computes stats when new_path is absent", () => {
    // A pure deletion (file removed) carries the path only on old_path; the
    // header must still show it, and +N/-N must be computed from the hunk.
    state.selectedFilePath = "deleted.txt";
    state.projectDiffCache = {
      "deleted.txt": {
        files: [{
          old_path: "deleted.txt",
          new_path: "",
          kind: "deleted",
          hunks: [{
            header: "@@ -1,2 +0,0 @@",
            lines: [
              { kind: "delete", old_line_no: 1, new_line_no: null, content: "gone 1" },
              { kind: "delete", old_line_no: 2, new_line_no: null, content: "gone 2" },
            ],
          }],
        }],
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("deleted.txt");
    expect(html).toContain("+0");
    expect(html).toContain("-2");
  });
});

describe("side panel Explorer viewer — file syntax highlighting", () => {
  beforeEach(() => {
    openPanelTab("explorer");
    state.selectedFilePath = "src/lib.rs";
    state.projectFileCache = {};
    state.projectFileLoading = false;
    state.projectFileError = null;
  });

  it("wraps each line in a highlighted <code class=\"hljs\"> for a known language", () => {
    state.projectFileCache = {
      "src/lib.rs": {
        path: "src/lib.rs", language: "rust", size: 22, binary: false, truncated: false,
        content: "fn main() {\n    println!();\n}\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    // Each line's content sits in a highlighted code cell.
    expect(html).toContain('class="hljs language-rust"');
    // The `fn` keyword gets a highlight.js token span (color is applied via CSS).
    expect(html).toContain("hljs-keyword");
    // Line numbers still render.
    expect(html).toContain("line-num");
  });

  // The diagnostic probe on `table.file-lines` is asserted in
  // src/test/file-view-highlight-probe.test.js, where reading it back out of
  // the DOM is also the consumed reference the data-attribute census wants.

  it("renders a binary placeholder without highlighting", () => {
    // A non-image binary: an image extension takes the viewer branch instead
    // (see the image-viewer suite below).
    state.selectedFilePath = "archive.zip";
    state.projectFileCache = {
      "archive.zip": { path: "archive.zip", language: "", size: 1024, binary: true, truncated: false, content: "" },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("Binary file");
    expect(html).not.toContain("hljs");
  });
});

describe("side panel Explorer viewer — media viewers", () => {
  beforeEach(() => {
    openPanelTab("explorer");
    state.projectFileCache = {};
    state.projectMediaCache = {};
    state.projectFileLoading = false;
    state.projectFileError = null;
  });

  it("renders the decoded image with its meta row", () => {
    state.selectedFilePath = ".oxagent/artifacts/chart-dark.png";
    state.projectFileCache = {
      ".oxagent/artifacts/chart-dark.png": {
        path: ".oxagent/artifacts/chart-dark.png", language: "", size: 68593,
        binary: true, truncated: false, content: "",
      },
    };
    state.projectMediaCache = {
      ".oxagent/artifacts/chart-dark.png": {
        mime: "image/png", size: 68593, dataUrl: "data:image/png;base64,AAECAw==",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    const img = inspector().querySelector("img.inspector-image");
    expect(img).not.toBeNull();
    expect(img.getAttribute("src")).toBe("data:image/png;base64,AAECAw==");
    expect(img.getAttribute("alt")).toBe(".oxagent/artifacts/chart-dark.png");
    // Meta row: path · size · mime.
    expect(html).toContain("image/png");
    expect(html).toContain("67 KB");
    expect(html).not.toContain("Binary file");
  });

  it("shows a loading state until the bytes land", () => {
    state.selectedFilePath = "shot.png";
    state.projectFileCache = {
      "shot.png": { path: "shot.png", language: "", size: 11, binary: true, truncated: false, content: "" },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("Loading image");
    expect(inspector().querySelector("img.inspector-image")).toBeNull();
    // The meta row is up already — the operator sees WHAT is loading.
    expect(html).toContain("shot.png");
  });

  it("reports the raw route's refusal with a retry instead of a broken image", () => {
    state.selectedFilePath = "huge.png";
    state.projectFileCache = {
      "huge.png": { path: "huge.png", language: "", size: 9000000, binary: true, truncated: false, content: "" },
    };
    state.projectMediaCache = {
      "huge.png": { error: "'huge.png' is 9000000 bytes; the cap is 8388608 bytes (8 MiB)." },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(inspector().querySelector("img.inspector-image")).toBeNull();
    expect(html).toContain("the cap is 8388608 bytes");
    const retry = inspector().querySelector('[data-action="retry-load-file"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset.path).toBe("huge.png");
  });

  it("keeps non-media binaries on the plain fallback", () => {
    for (const path of ["app.dmg", "scan.bmp", "vector.svg", "noextension"]) {
      state.selectedFilePath = path;
      state.projectFileCache = {
        [path]: { path, language: "", size: 32, binary: true, truncated: false, content: "" },
      };
      state.projectMediaCache = {};
      renderSidePanel();
      const html = inspector().innerHTML;
      expect(html).toContain("Binary file");
      expect(inspector().querySelector("img.inspector-image")).toBeNull();
      expect(inspector().querySelector("audio.inspector-audio")).toBeNull();
    }
  });

  it("renders a native player over the cached object URL", () => {
    state.selectedFilePath = "house beat.wav";
    state.projectFileCache = {
      "house beat.wav": {
        path: "house beat.wav", language: "", size: 2457600,
        binary: true, truncated: false, content: "",
      },
    };
    state.projectMediaCache = {
      "house beat.wav": { mime: "audio/wav", size: 2457600, objectUrl: "blob:mock-1" },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    const audio = inspector().querySelector("audio.inspector-audio");
    expect(audio).not.toBeNull();
    // The native transport is what makes it a player, not a bare element.
    expect(audio.hasAttribute("controls")).toBe(true);
    expect(audio.getAttribute("src")).toBe("blob:mock-1");
    expect(audio.getAttribute("preload")).toBe("metadata");
    // Never autoplay — the operator presses play.
    expect(audio.hasAttribute("autoplay")).toBe(false);
    // Meta row: path · size · mime, and the binary fallback is gone.
    expect(html).toContain("audio/wav");
    expect(html).toContain("2.3 MB");
    expect(html).toContain("house beat.wav");
    expect(html).not.toContain("Binary file");
  });

  it("claims audio before the binary branch, so a player beats a source listing", () => {
    // A short clip can carry no null byte in the text route's 8 KiB probe and
    // be reported `binary: false`; the extension is the honest classifier.
    state.selectedFilePath = "clip.mp3";
    state.projectFileCache = {
      "clip.mp3": {
        path: "clip.mp3", language: "text", size: 12,
        binary: false, truncated: false, content: "ID3notreallytext",
      },
    };
    state.projectMediaCache = {
      "clip.mp3": { mime: "audio/mpeg", size: 12, objectUrl: "blob:mock-2" },
    };
    renderSidePanel();
    expect(inspector().querySelector("audio.inspector-audio")).not.toBeNull();
    expect(inspector().innerHTML).not.toContain("file-lines");
  });

  it("shows a loading state until the audio bytes land", () => {
    state.selectedFilePath = "beat.mp3";
    state.projectFileCache = {
      "beat.mp3": { path: "beat.mp3", language: "", size: 9, binary: true, truncated: false, content: "" },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("Loading audio");
    expect(inspector().querySelector("audio.inspector-audio")).toBeNull();
    expect(html).toContain("beat.mp3");
  });

  it("reports an audio refusal with a retry instead of a dead player", () => {
    state.selectedFilePath = "huge.wav";
    state.projectFileCache = {
      "huge.wav": { path: "huge.wav", language: "", size: 9000000, binary: true, truncated: false, content: "" },
    };
    state.projectMediaCache = {
      "huge.wav": { error: "'huge.wav' is 9000000 bytes; the cap is 8388608 bytes (8 MiB)." },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(inspector().querySelector("audio.inspector-audio")).toBeNull();
    expect(html).toContain("the cap is 8388608 bytes");
    const retry = inspector().querySelector('[data-action="retry-load-file"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset.path).toBe("huge.wav");
  });

  it("keeps the same object URL across re-renders so playback is not reset", () => {
    state.selectedFilePath = "beat.wav";
    state.projectFileCache = {
      "beat.wav": { path: "beat.wav", language: "", size: 12, binary: true, truncated: false, content: "" },
    };
    state.projectMediaCache = {
      "beat.wav": { mime: "audio/wav", size: 12, objectUrl: "blob:mock-1" },
    };
    renderSidePanel();
    const before = inspector().querySelector("audio.inspector-audio");
    renderSidePanel();
    const after = inspector().querySelector("audio.inspector-audio");
    // Same live node and same `src`: morphdom reuses the element, so a repaint
    // mid-listen does not restart the track.
    expect(after).toBe(before);
    expect(after.getAttribute("src")).toBe("blob:mock-1");
  });
});

describe("side panel Explorer viewer — markdown file preview", () => {
  beforeEach(() => {
    openPanelTab("explorer");
    state.selectedFilePath = "README.md";
    state.projectFileCache = {};
    state.projectFileLoading = false;
    state.projectFileError = null;
    state.fileViewMode = "preview";
  });

  it("renders markdown as a rich document by default", () => {
    state.projectFileCache = {
      "README.md": {
        path: "README.md", language: "markdown", size: 26, binary: false, truncated: false,
        content: "# Title\n\nSome **bold** text.\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    // The chat markdown pipeline output, not the raw source table.
    expect(html).toContain("markdown-body");
    expect(html).toContain("<h1>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).not.toContain("line-num");
  });

  it("offers the Preview/Source toggle on markdown files", () => {
    state.projectFileCache = {
      "README.md": {
        path: "README.md", language: "markdown", size: 8, binary: false, truncated: false,
        content: "# hi\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain('data-action="toggle-file-view"');
    expect(html).toContain('data-mode="preview"');
    expect(html).toContain('data-mode="source"');
  });

  it("shows the raw source table in source mode", () => {
    state.fileViewMode = "source";
    state.projectFileCache = {
      "README.md": {
        path: "README.md", language: "markdown", size: 8, binary: false, truncated: false,
        content: "# hi\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("line-num");
    expect(html).not.toContain("markdown-body");
    // The toggle stays available to switch back.
    expect(html).toContain('data-action="toggle-file-view"');
  });

  it("treats .markdown files as markdown even though the gateway labels them text", () => {
    state.selectedFilePath = "NOTES.markdown";
    state.projectFileCache = {
      "NOTES.markdown": {
        path: "NOTES.markdown", language: "text", size: 8, binary: false, truncated: false,
        content: "# hi\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("markdown-body");
    expect(html).toContain("<h1>");
  });

  it("leaves non-markdown files on the source table without a toggle", () => {
    state.selectedFilePath = "src/lib.rs";
    state.projectFileCache = {
      "src/lib.rs": {
        path: "src/lib.rs", language: "rust", size: 22, binary: false, truncated: false,
        content: "fn main() {}\n",
      },
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("line-num");
    expect(html).not.toContain('data-action="toggle-file-view"');
    expect(html).not.toContain("markdown-body");
  });
});

describe("side panel Explorer viewer — Show in Canvas on HTML docs", () => {
  beforeEach(() => {
    openPanelTab("explorer");
    state.projectFileCache = {};
    state.projectFileLoading = false;
    state.projectFileError = null;
    state.fileViewMode = "source";
  });

  it("offers Show in Canvas on an .html file, carrying the workspace path", () => {
    state.selectedFilePath = "docs/guide.html";
    state.projectFileCache = {
      "docs/guide.html": {
        path: "docs/guide.html", language: "html", size: 41, binary: false, truncated: false,
        content: "<!doctype html><title>guide</title>\n",
      },
    };
    renderSidePanel();
    const button = inspector().querySelector('[data-action="show-file-in-canvas"]');
    expect(button, "an HTML doc lost its operator push to the Canvas").not.toBeNull();
    expect(button.dataset.path).toBe("docs/guide.html");
    // Source stays the default view — the button is the route to the render.
    expect(inspector().innerHTML).toContain("line-num");
  });

  it("offers it for .htm too (the gateway's kind map includes both)", () => {
    state.selectedFilePath = "legacy.htm";
    state.projectFileCache = {
      "legacy.htm": {
        path: "legacy.htm", language: "html", size: 9, binary: false, truncated: false,
        content: "<p>old</p>\n",
      },
    };
    renderSidePanel();
    expect(inspector().querySelector('[data-action="show-file-in-canvas"]')).not.toBeNull();
  });

  it("offers no push for files the Canvas would only wrap in a file card", () => {
    state.selectedFilePath = "src/lib.rs";
    state.projectFileCache = {
      "src/lib.rs": {
        path: "src/lib.rs", language: "rust", size: 22, binary: false, truncated: false,
        content: "fn main() {}\n",
      },
    };
    renderSidePanel();
    expect(inspector().querySelector('[data-action="show-file-in-canvas"]')).toBeNull();
  });
});

describe("side panel — empty states", () => {
  it("renders nothing when the panel is closed", () => {
    state.sidePanel.open = false;
    state.sidePanel.floating = false;
    renderSidePanel();
    // The panel pane is cleared when the panel is closed.
    expect(inspector().innerHTML).toBe("");
  });
});

describe("side panel Review tab — artifact review (swarm apply)", () => {
  beforeEach(() => {
    openPanelTab("review");
    state.artifactReview = {
      childIndex: 2,
      swarmRunId: "run-1",
      loading: false,
      error: null,
      applying: false,
      result: null,
      artifact: {
        integration_state: "pending_review",
        base_revision: "abc123def456",
        head_revision: "fff000111222",
        head: "abc123def456",
        changed_files: ["pkg/case.py", "tests/test_case.py"],
      },
    };
  });

  it("renders Apply + Discard on pending_review", () => {
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("apply-artifact");
    expect(html).toContain("discard-artifact");
    expect(html).toContain("Apply changes");
    // Destructive-trigger tint: Discard deletes the child's
    // produced ref, so it carries the danger tint like every other destructive
    // trigger (menu deletes, provider deletes, storage purge).
    const discard = inspector().querySelector('[data-action="discard-artifact"]');
    expect(discard.classList.contains("danger")).toBe(true);
    expect(inspector().querySelector('[data-action="apply-artifact"]').classList.contains("primary")).toBe(true);
  });

  it("renders Retry apply + Discard on conflict (Bug 2b: previously the buttons vanished)", () => {
    state.artifactReview.artifact.integration_state = "conflict";
    state.artifactReview.result = "Conflict: could not apply…";
    renderSidePanel();
    const html = inspector().innerHTML;
    // Buttons must still be present so the user can retry.
    expect(html).toContain("apply-artifact");
    expect(html).toContain("Retry apply");
    expect(html).toContain("discard-artifact");
    // Conflict result is surfaced with a conflict-specific style + hint.
    expect(html).toContain("artifact-result--conflict");
    expect(html).toContain("Retry");
  });

  it("renders no Apply/Discard on applied (terminal state)", () => {
    state.artifactReview.artifact.integration_state = "applied";
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).not.toContain("apply-artifact");
    expect(html).not.toContain("discard-artifact");
  });
});
