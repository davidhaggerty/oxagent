// The Review tab's diff surface: the scope toolbar, the states a panel can be
// in before a diff lands, and the per-call diff block a transcript cell
// renders. The panel used to open onto "No diff loaded." with no fetch behind
// it and no way to ask for one.

import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state } from "../test/_harness.js";
import { renderSidePanel } from "./side-panel.js";
import { toolDiffBlock } from "./project.js";

const inspector = () => document.querySelector("#inspectorPane");

function openPanelTab(type) {
  state.sidePanel.open = true;
  state.sidePanel.tabs = [{ id: type, type }];
  state.sidePanel.activeTabId = type;
  state.sidePanel.floating = false;
}

// The exact text the patch engine's unified-diff builder emits for a one-line
// modification (pinned byte-for-byte on the Rust side in
// crates/tools/src/builtin/unified_diff.rs) — a cross-language fixture: if
// either side changes shape, one of the two tests fails.
const ENGINE_DIFF = [
  "diff --git a/src/main.rs b/src/main.rs",
  "--- a/src/main.rs",
  "+++ b/src/main.rs",
  "@@ -1,3 +1,3 @@",
  " fn main() {",
  '-    println!("old");',
  '+    println!("new");',
  " }",
  "",
].join("\n");

const MODIFIED_FILE = {
  old_path: "src/main.rs",
  new_path: "src/main.rs",
  kind: "modified",
  hunks: [{
    header: "@@ -1,3 +1,3 @@",
    lines: [
      { kind: "context", old_line_no: 1, new_line_no: 1, content: "fn main() {" },
      { kind: "delete", old_line_no: 2, new_line_no: null, content: '    println!("old");' },
      { kind: "add", old_line_no: null, new_line_no: 2, content: '    println!("new");' },
      { kind: "context", old_line_no: 3, new_line_no: 3, content: "}" },
    ],
  }],
};

beforeEach(() => {
  openPanelTab("review");
  state.artifactReview = null;
  state.selectedFilePath = null;
  state.projectDiffCache = {};
  state.projectDiffLoading = false;
  state.projectDiffError = null;
  state.reviewCallDiff = null;
  state.diffViewMode = "unified";
  // The session-changes index folds `state.history`, and the harness resets no
  // state between tests — a test that seeds a transcript would otherwise hand
  // its rows to every test after it.
  state.history = [];
});

describe("Review tab — scope toolbar", () => {
  it("names the whole working tree as the scope and offers a refresh", () => {
    state.projectDiffCache = { __full__: { files: [MODIFIED_FILE] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("diff-toolbar");
    expect(html).toContain("Working tree");
    expect(html).toContain('data-action="refresh-project-diff"');
    // Unscoped: there is no "back to all changes" to offer.
    expect(html).not.toContain('data-action="review-diff-scope"');
  });

  it("names the file in focus and offers the way back to the whole tree", () => {
    state.selectedFilePath = "src/main.rs";
    state.projectDiffCache = { "src/main.rs": { files: [MODIFIED_FILE] } };
    renderSidePanel();
    const all = inspector().querySelector('[data-action="review-diff-scope"]');
    expect(all).not.toBeNull();
    // An empty path IS the whole-tree scope — the same handler both ways.
    expect(all.dataset.path).toBe("");
    expect(inspector().innerHTML).toContain("src/main.rs");
  });

  it("keeps the scope legible in the empty and failed states", () => {
    state.selectedFilePath = "src/main.rs";
    renderSidePanel();
    expect(inspector().innerHTML).toContain("src/main.rs");
    state.projectDiffError = "gateway exploded";
    renderSidePanel();
    expect(inspector().innerHTML).toContain("gateway exploded");
    expect(inspector().innerHTML).toContain("diff-toolbar");
  });
});

describe("Review tab — load states", () => {
  it("offers a load instead of a dead end when nothing is cached", () => {
    // The regression: the panel rendered "No diff loaded." as plain text, with
    // no fetcher behind it and no button to ask for one.
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("No diff loaded for this scope.");
    expect(html).toContain('data-action="refresh-project-diff"');
  });

  it("keeps a cached diff on screen while a refresh is in flight", () => {
    // projectDiffLoading covers a revalidation too; blanking to a spinner over
    // content the operator is already reading is the flicker that makes a
    // refresh feel like a reload.
    state.projectDiffCache = { __full__: { files: [MODIFIED_FILE] } };
    state.projectDiffLoading = true;
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).not.toContain("Loading diff");
    expect(html).toContain("diff-line--add");
  });

  it("spins on a first load", () => {
    state.projectDiffLoading = true;
    renderSidePanel();
    expect(inspector().innerHTML).toContain("Loading diff");
  });

  it("says which scope has no changes", () => {
    state.selectedFilePath = "src/clean.rs";
    state.projectDiffCache = { "src/clean.rs": { files: [] } };
    renderSidePanel();
    expect(inspector().innerHTML).toContain("No changes to src/clean.rs.");
    state.selectedFilePath = null;
    state.projectDiffCache = { __full__: { files: [] } };
    renderSidePanel();
    expect(inspector().innerHTML).toContain("No changes in the working tree.");
  });
});

describe("toolDiffBlock — the call's own diff in a transcript cell", () => {
  it("parses the engine's unified diff into the panel's renderer", () => {
    const block = toolDiffBlock([{ path: "src/main.rs", diff: ENGINE_DIFF, truncated: false }]);
    expect(block).toContain("tc-diff");
    // The parser keys files off the `diff --git` line; without it the block
    // would render as nothing at all.
    expect(block).toContain("src/main.rs");
    expect(block).toContain("diff-line--add");
    expect(block).toContain("diff-line--delete");
    // Gutters carry the file's own numbers (the hunk starts at 1 on both
    // sides), so the deleted and added lines are line 2 — not 3.
    expect(block).toMatch(/diff-line-old">2</);
    expect(block).toMatch(/diff-line-new">2</);
    expect(block).not.toContain("tc-diff-note");
  });

  it("flags a diff the engine cut short", () => {
    const block = toolDiffBlock([{ path: "big.txt", diff: ENGINE_DIFF, truncated: true }]);
    expect(block).toContain("tc-diff-note");
    expect(block).toContain("Diff cut short");
  });

  it("renders nothing when the result carries no readable diff", () => {
    // The patch engine omits `file_diffs` for identical bytes and binary
    // writes; the cell must fall back to the tool's own output, not to an
    // empty diff frame.
    expect(toolDiffBlock([])).toBe("");
    expect(toolDiffBlock([{ path: "logo.png", diff: "", truncated: true }])).toBe("");
  });
});

describe("Review tab — the call's own diff", () => {
  beforeEach(() => {
    state.selectedFilePath = "src/main.rs";
  });

  it("paints the call's recorded diff without reading the tree", () => {
    // A patch chip's click promises THE change that call made. The working
    // tree cannot keep that promise once the run committed, staged, or
    // reverted — so the per-call view renders from the transcript and never
    // touches the diff cache: empty here on purpose.
    state.reviewCallDiff = {
      callId: "call-1",
      path: "src/main.rs",
      entries: [{ path: "src/main.rs", diff: ENGINE_DIFF, truncated: false }],
    };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("diff-scope-call");
    expect(html).toContain("this call");
    expect(html).toContain("src/main.rs");
    expect(html).toContain("diff-line--add");
    // The exit is offered, in both directions: back to the whole tree, and to
    // the same scope read against the working tree.
    expect(html).toContain('data-action="review-working-tree"');
    expect(html).toContain('data-action="review-diff-scope"');
    // No tree state leaks in — no empty state, no spinner, no fetch button.
    expect(html).not.toContain("No changes to");
    expect(html).not.toContain("No diff loaded");
    expect(html).not.toContain("Loading diff");
  });

  it("says so plainly when the call carries no readable diff", () => {
    state.reviewCallDiff = { callId: "call-2", path: "logo.png", entries: [{ path: "logo.png", diff: "", truncated: true }] };
    renderSidePanel();
    expect(inspector().innerHTML).toContain("This call recorded no file diff.");
  });
});

// The session-changes index (state/changed-files.js + renderRecentFiles): the
// Review tab's answer to "what did the run touch", read from the transcript
// rather than the tree. Its reason to exist is the state below — a CLEAN tree,
// where the tree's own verdict is "no changes" and this list is the only thing
// on screen that names the run's work.
describe("Review tab — the session-changes index", () => {
  const editedMainRs = () => [
    { role: "tool", tool_call_id: "c1", tool_results: [{ data: { file_diffs: [{ path: "src/main.rs", diff: ENGINE_DIFF, truncated: false }] } }] },
  ];

  it("names the session's edits under a clean tree", () => {
    state.history = editedMainRs();
    state.projectDiffCache = { __full__: { files: [] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("Changed this session");
    expect(html).toContain("src/main.rs");
    // The stat is the recorded diff's own counts (one add, one delete).
    expect(html).toMatch(/diff-stat--add">\+1</);
    expect(html).toMatch(/diff-stat--del">-1</);
    // And the tree's verdict now explains itself rather than contradicting
    // the list sitting above it.
    expect(html).toContain("No changes in the working tree — the edits above are already committed or ignored.");
  });

  it("makes every row the scope control for its own file", () => {
    state.history = editedMainRs();
    state.projectDiffCache = { __full__: { files: [] } };
    renderSidePanel();
    const row = inspector().querySelector(".recent-file");
    expect(row).not.toBeNull();
    expect(row.dataset.action).toBe("review-diff-scope");
    expect(row.dataset.path).toBe("src/main.rs");
  });

  it("marks the row whose file is in focus", () => {
    state.history = editedMainRs();
    state.selectedFilePath = "src/main.rs";
    state.projectDiffCache = { "src/main.rs": { files: [] } };
    renderSidePanel();
    const row = inspector().querySelector(".recent-file");
    expect(row.getAttribute("aria-pressed")).toBe("true");
    expect(row.className).toContain("recent-file--active");
  });

  it("ships nothing when the transcript recorded no edits", () => {
    // A session that has not written yet keeps the bare line: an empty index
    // frame would be chrome promising a list that does not exist.
    state.projectDiffCache = { __full__: { files: [] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).not.toContain("Changed this session");
    expect(html).toContain("No changes in the working tree.");
  });

  it("counts a file edited more than once", () => {
    state.history = [
      { role: "tool", tool_call_id: "c1", tool_results: [{ data: { file_diffs: [{ path: "src/main.rs", diff: ENGINE_DIFF }] } }] },
      { role: "tool", tool_call_id: "c2", tool_results: [{ data: { file_diffs: [{ path: "src/main.rs", diff: ENGINE_DIFF }] } }] },
    ];
    state.projectDiffCache = { __full__: { files: [] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("recent-file-edits");
    expect(html).toContain("2×");
    // One row for the file, not one per edit.
    expect(inspector().querySelectorAll(".recent-file")).toHaveLength(1);
  });

  it("stands down for the per-call view, which reads one call on purpose", () => {
    state.history = editedMainRs();
    state.reviewCallDiff = { callId: "c1", path: "src/main.rs", entries: [{ path: "src/main.rs", diff: ENGINE_DIFF }] };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).toContain("diff-scope-call");
    expect(html).not.toContain("Changed this session");
  });
});

// A scope the working tree has nothing to say about — the run worked inside a
// nested checkout (`.oxagent/worktrees/<name>/…`), wrote under a gitignored
// root, or committed before the click. The index row above already counted the
// file's lines from the transcript, so the panel owes that click the change
// instead of "No changes to <path>" printed directly beneath a +7 −0 row.
describe("Review tab — a scope the tree cannot see", () => {
  const WORKTREE_PATH = ".oxagent/worktrees/swarm-fixes/docs/grug-swarm.md";
  const WORKTREE_DIFF = [
    `diff --git a/${WORKTREE_PATH} b/${WORKTREE_PATH}`,
    `--- a/${WORKTREE_PATH}`,
    `+++ b/${WORKTREE_PATH}`,
    "@@ -1,2 +1,3 @@",
    " # Grug swarm",
    "+Delegation defaults are per worker now.",
    " ",
  ].join("\n");
  const editedWorktreeFile = () => [
    { role: "tool", tool_call_id: "c1", tool_results: [{ data: { file_diffs: [{ path: WORKTREE_PATH, diff: WORKTREE_DIFF, truncated: false }] } }] },
  ];

  it("answers the click from the transcript when the tree has nothing", () => {
    state.history = editedWorktreeFile();
    state.selectedFilePath = WORKTREE_PATH;
    state.projectDiffCache = { [WORKTREE_PATH]: { files: [] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).not.toContain(`No changes to ${WORKTREE_PATH}`);
    expect(html).toContain("the change this session recorded");
    expect(html).toContain("Delegation defaults are per worker now.");
    expect(html).toContain("diff-line--add");
    // It is the same frame: the scope toolbar and the index that named the
    // file both stay, so the fallback is an answer inside the panel rather
    // than a different surface.
    expect(html).toContain("diff-toolbar");
    expect(html).toContain("Changed this session");
  });

  it("lets the working tree win when the tree has the change", () => {
    // The transcript copy is a fallback, never a replacement: once the tree can
    // answer, the live diff is the one on screen.
    state.history = editedWorktreeFile();
    state.selectedFilePath = WORKTREE_PATH;
    state.projectDiffCache = { [WORKTREE_PATH]: { files: [{ ...MODIFIED_FILE, old_path: WORKTREE_PATH, new_path: WORKTREE_PATH }] } };
    renderSidePanel();
    const html = inspector().innerHTML;
    expect(html).not.toContain("the change this session recorded");
    expect(html).toContain("diff-viewer");
  });

  it("keeps the bare verdict for a path the session never wrote", () => {
    state.selectedFilePath = "src/clean.rs";
    state.projectDiffCache = { "src/clean.rs": { files: [] } };
    renderSidePanel();
    expect(inspector().innerHTML).toContain("No changes to src/clean.rs.");
  });
});

// The diff-ink rule, as a contract: inside an add/delete line the `code.hljs`
// wrapper inherits that line's diff ink (unhighlighted text — punctuation,
// operators — reads in the diff color), highlight.js token spans overlay the
// theme palette's own ink on top of it, and the add/remove signal is carried
// by the line's background tint, never by re-inking tokens. Without the pin,
// a future "make diffs monochrome" or "tint the tokens too" edit lands
// silently and every review surface changes meaning with it.
describe("Diff ink rule — tokens keep theme ink, the line tint carries the signal", () => {
  const CSS = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const cssRules = CSS.replace(/\/\*[\s\S]*?\*\//g, "");

  const ruleFor = (selector) => {
    const match = cssRules.match(new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*{([^}]*)}`));
    return match ? match[1] : null;
  };

  it("gives the code wrapper the line's diff ink, both view modes", () => {
    for (const [selector, ink] of [
      [".diff-line--add .diff-line-content code.hljs", "var(--good-ink)"],
      [".diff-line--delete .diff-line-content code.hljs", "var(--bad-ink)"],
      [".diff-cell--add code.hljs", "var(--good-ink)"],
      [".diff-cell--delete code.hljs", "var(--bad-ink)"],
    ]) {
      const body = ruleFor(selector);
      expect([selector, body]).toEqual([selector, expect.stringContaining(`color: ${ink}`)]);
    }
  });

  it("never re-inks a token class inside an add/delete line", () => {
    // The bare `code.hljs` wrapper is the only hljs descendant the diff
    // rules may name; `.hljs-<token>` under a diff line would override the
    // theme palette exactly where the reader needs syntax to stay stable.
    expect(cssRules.match(/\.diff-(?:line|cell)--(?:add|delete)[^{]*\.hljs-[a-z]/)).toBeNull();
  });

  it("carries the add/remove signal on the background tint, both view modes", () => {
    for (const [selector, tint] of [
      [".diff-line--add", "var(--good)"],
      [".diff-line--delete", "var(--bad)"],
      [".diff-cell--add", "var(--good)"],
      [".diff-cell--delete", "var(--bad)"],
    ]) {
      const body = ruleFor(selector);
      expect([selector, body]).toEqual([selector, expect.stringContaining(`background: color-mix(in srgb, ${tint}`)]);
    }
  });
});
