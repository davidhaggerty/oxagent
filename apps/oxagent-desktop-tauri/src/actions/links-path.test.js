// A workspace path written in transcript prose was inert text: the thing an
// operator most wants to click, saying nothing when clicked. Inline code that
// reads as a workspace path (`lib/markdown.js` tags it) now reveals the file in
// the platform file manager, and ⌘/Ctrl-click copies the absolute path
// (`actions/links.js` resolves it, refusing escapes and strangers).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { invokeMock, state, chat } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";
import { absoluteWorkspacePath, indexedPathMatch } from "./links.js";
import { renderMarkdown } from "../lib/markdown.js";
import "../actions.js"; // wires the delegated dispatch these clicks ride on

const WORKSPACE = "/tmp/path-links-ws";

describe("workspace path resolution", () => {
  it("resolves relative paths inside the workspace", () => {
    expect(absoluteWorkspacePath(WORKSPACE, "docs/x.png")).toBe(`${WORKSPACE}/docs/x.png`);
    expect(absoluteWorkspacePath(WORKSPACE, "./docs/x.png")).toBe(`${WORKSPACE}/docs/x.png`);
    expect(absoluteWorkspacePath(`${WORKSPACE}/`, "docs/x.png")).toBe(`${WORKSPACE}/docs/x.png`);
  });

  it("keeps an absolute path only when it is inside the workspace", () => {
    expect(absoluteWorkspacePath(WORKSPACE, `${WORKSPACE}/docs/x.png`)).toBe(`${WORKSPACE}/docs/x.png`);
    expect(absoluteWorkspacePath(WORKSPACE, WORKSPACE)).toBe(WORKSPACE);
    expect(absoluteWorkspacePath(WORKSPACE, "/etc/passwd")).toBeNull();
    // A sibling directory sharing the prefix is not inside it.
    expect(absoluteWorkspacePath(WORKSPACE, `${WORKSPACE}-other/x.png`)).toBeNull();
  });

  it("refuses escapes and answers null with no workspace", () => {
    expect(absoluteWorkspacePath(WORKSPACE, "../secrets")).toBeNull();
    expect(absoluteWorkspacePath(WORKSPACE, "docs/../../secrets")).toBeNull();
    expect(absoluteWorkspacePath(null, "docs/x.png")).toBeNull();
    expect(absoluteWorkspacePath(WORKSPACE, "  ")).toBeNull();
  });
});

describe("path tagging in rendered markdown", () => {
  it("tags inline code that reads as a workspace path", () => {
    const html = renderMarkdown("See `src/lib/markdown.js` for it.", { cache: false });
    expect(html).toContain('data-action="reveal-file-path"');
    expect(html).toContain('data-path="src/lib/markdown.js"');
  });

  it("leaves commands, bare segments and prose alone", () => {
    for (const snippet of ["cargo test", "foo/bar", "and/or", "1/2/3"]) {
      const html = renderMarkdown(`Run \`${snippet}\` now.`, { cache: false });
      expect(html, snippet).not.toContain("reveal-file-path");
    }
  });

  it("leaves fenced code blocks untouched", () => {
    const html = renderMarkdown("```\nopen src/lib/markdown.js\n```", { cache: false });
    expect(html).not.toContain("reveal-file-path");
    expect(html).toContain("src/lib/markdown.js");
  });

  it("does not tag a path carrying shell or markup characters", () => {
    const html = renderMarkdown("See `src/lib/$x.js` here.", { cache: false });
    expect(html).not.toContain("reveal-file-path");
  });
});

describe("clicking a tagged path", () => {
  const history = [
    { role: "user", content: "where is it", timestamp: "2026-10-31T00:00:00Z" },
    {
      role: "assistant",
      content:
        "The renderer is `src/lib/markdown.js` today; the notes live at `/Volumes/elsewhere/notes.md`.",
      reasoning_content: "",
      timestamp: "2026-10-31T00:00:01Z",
    },
    {
      role: "assistant",
      content: "Fingerprints are in `agent/src/prefix_fingerprint.rs` for every request.",
      reasoning_content: "",
      timestamp: "2026-10-31T00:00:02Z",
    },
  ];

  let clipboardSpy;

  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T", message_count: 2, project_root: WORKSPACE }];
    state.selectedSessionId = "s1";
    state.history = history;
    state.streaming = null;
    state.oxloop = null;
    state.attachments = [];
    state.contextMenu = null;
    state.projectFileIndex = null;
    state.toasts = [];
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(null);
    clipboardSpy = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: clipboardSpy },
      configurable: true,
    });
    renderChat();
  });

  function pathButton(match = "src/lib/markdown.js") {
    const button = [...chat.querySelectorAll('[data-action="reveal-file-path"]')]
      .find((el) => (el.dataset.path || "").includes(match));
    expect(button, `tagged path button for ${match}`).toBeTruthy();
    return button;
  }

  function click(el, init = {}) {
    el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, button: 0, ...init }));
  }

  // The reveal handler awaits the panel root first (a benchmark cell's
  // workspace is fetched, not read from the thread), so every click settles
  // before the assertion.
  it("reveals the resolved file in the platform file manager", async () => {
    await clickAndSettle(pathButton());
    const call = invokeMock.mock.calls.find((entry) => entry[0] === "reveal_in_finder");
    expect(call, "reveal_in_finder call").toBeTruthy();
    expect(call[1]).toEqual({ path: `${WORKSPACE}/src/lib/markdown.js` });
  });

  it("⌘/Ctrl-click copies the absolute path instead", async () => {
    await clickAndSettle(pathButton(), { metaKey: true });
    expect(clipboardSpy).toHaveBeenCalledWith(`${WORKSPACE}/src/lib/markdown.js`);
    expect(invokeMock.mock.calls.some((entry) => entry[0] === "reveal_in_finder")).toBe(false);
  });

  it("refuses an absolute path outside the session workspace", async () => {
    await clickAndSettle(pathButton("notes.md"));
    expect(invokeMock.mock.calls.some((entry) => entry[0] === "reveal_in_finder")).toBe(false);
    expect(clipboardSpy).not.toHaveBeenCalled();
  });

  // A model names a file the way its own tree reads — `agent/src/x.rs` for a
  // crate that lives under `crates/` — so the literal join from the workspace
  // root points at nothing and the reveal is refused. The workspace file index
  // (the `@`-mention cache) then answers with the file the name belongs to.
  const CRATE_FILE = {
    path: "crates/agent/src/prefix_fingerprint.rs",
    name: "prefix_fingerprint.rs",
  };
  const CRATE_ABSOLUTE = `${WORKSPACE}/${CRATE_FILE.path}`;

  function seedIndex(entries) {
    state.projectFileIndex = { sessionId: "s1", entries, truncated: false };
  }

  /// The shell refuses a path that does not exist — the contract the fallback
  /// rides on, so the mock refuses everything outside `existing`.
  function revealOnly(existing) {
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== "reveal_in_finder") return null;
      if (!existing.includes(args.path)) throw new Error(`Path does not exist: ${args.path}`);
      return null;
    });
  }

  function revealPaths() {
    return invokeMock.mock.calls
      .filter((entry) => entry[0] === "reveal_in_finder")
      .map((entry) => entry[1].path);
  }

  async function clickAndSettle(el, init = {}) {
    click(el, init);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await new Promise((resolve) => setTimeout(resolve, 0));
  }

  it("reveals the indexed file when the literal join does not exist", async () => {
    seedIndex([CRATE_FILE]);
    revealOnly([CRATE_ABSOLUTE]);
    await clickAndSettle(pathButton("prefix_fingerprint.rs"));
    expect(revealPaths()).toEqual([`${WORKSPACE}/agent/src/prefix_fingerprint.rs`, CRATE_ABSOLUTE]);
    expect(state.toasts.some((toast) => String(toast.message).includes("Couldn't reveal"))).toBe(false);
  });

  it("never consults the index when the literal path reveals", async () => {
    seedIndex([CRATE_FILE]);
    revealOnly([`${WORKSPACE}/src/lib/markdown.js`]);
    await clickAndSettle(pathButton());
    expect(revealPaths()).toEqual([`${WORKSPACE}/src/lib/markdown.js`]);
    expect(invokeMock.mock.calls.some((entry) => entry[0] === "gateway_request")).toBe(false);
  });

  it("toasts the shell's error when no indexed file matches either", async () => {
    seedIndex([]);
    invokeMock.mockImplementation(async (command) => {
      if (command === "reveal_in_finder") throw new Error("Path does not exist: nope");
      return null;
    });
    await clickAndSettle(pathButton("prefix_fingerprint.rs"));
    expect(revealPaths()).toEqual([`${WORKSPACE}/agent/src/prefix_fingerprint.rs`]);
    expect(state.toasts.map((toast) => toast.message)).toEqual([
      "Couldn't reveal file: Path does not exist: nope",
    ]);
  });

  it("⌘/Ctrl-click copies the indexed path, not the failed join", async () => {
    seedIndex([CRATE_FILE]);
    await clickAndSettle(pathButton("prefix_fingerprint.rs"), { metaKey: true });
    expect(clipboardSpy).toHaveBeenCalledWith(CRATE_ABSOLUTE);
  });

  it("⌘/Ctrl-click ignores another session's cached index", async () => {
    state.projectFileIndex = { sessionId: "s9", entries: [CRATE_FILE], truncated: false };
    await clickAndSettle(pathButton("prefix_fingerprint.rs"), { metaKey: true });
    expect(clipboardSpy).toHaveBeenCalledWith(`${WORKSPACE}/agent/src/prefix_fingerprint.rs`);
  });
});

describe("indexed path matching", () => {
  const entries = [
    { path: "crates/agent/src/prefix_fingerprint.rs", name: "prefix_fingerprint.rs" },
    { path: "fixtures/demo/src/prefix_fingerprint.rs", name: "prefix_fingerprint.rs" },
    { path: "src/lib/markdown.js", name: "markdown.js" },
    { path: "docs/Plan.md", name: "Plan.md" },
  ];

  it("answers with the file a partially-named path belongs to", () => {
    expect(indexedPathMatch(entries, "agent/src/prefix_fingerprint.rs"))
      .toBe("crates/agent/src/prefix_fingerprint.rs");
    expect(indexedPathMatch(entries, "./src/lib/markdown.js")).toBe("src/lib/markdown.js");
  });

  it("prefers the shallowest namesake, then the shorter path", () => {
    expect(indexedPathMatch(entries, "src/prefix_fingerprint.rs"))
      .toBe("crates/agent/src/prefix_fingerprint.rs");
    expect(indexedPathMatch(entries, "prefix_fingerprint.rs"))
      .toBe("crates/agent/src/prefix_fingerprint.rs");
  });

  it("matches case-insensitively but answers with the indexed spelling", () => {
    expect(indexedPathMatch(entries, "docs/plan.md")).toBe("docs/Plan.md");
  });

  it("only matches whole path segments and never re-roots an absolute path", () => {
    expect(indexedPathMatch(entries, "fix_fingerprint.rs")).toBeNull();
    expect(indexedPathMatch(entries, "markdown.js/extra")).toBeNull();
    expect(indexedPathMatch(entries, "/crates/agent/src/prefix_fingerprint.rs")).toBeNull();
    expect(indexedPathMatch([], "src/lib/markdown.js")).toBeNull();
    expect(indexedPathMatch(null, "src/lib/markdown.js")).toBeNull();
  });
});
