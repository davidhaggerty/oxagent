// Tests for the @-file-mention autocomplete (render/file-mentions.js).
//
// Three layers, mirroring slash-commands.test.js: (1) the trigger helper —
// when a caret sits in a live `@token`; (2) the filter/ranking helper; (3)
// the imperative controller — open/filter/navigate/accept, including the
// attachment-staging side effect and the lazy file-index fetch.

import { describe, it, expect, beforeEach, vi } from "vitest";
import "../test/_harness.js";
import { invokeMock, state } from "../test/_harness.js";
import {
  mentionQueryForDraft,
  filterFileMentions,
  openFileMentionAutocomplete,
  closeFileMentionAutocomplete,
  reconcileFileMentionAnchor,
  fileMentionAutocompleteOpen,
  fileMentionAutocompleteMatches,
  fileMentionAutocompleteActiveIndex,
  moveFileMentionActive,
  acceptFileMention,
  fileMentionClick,
} from "./file-mentions.js";
import { fileIconNameForPath, isMarkdownPath, icon } from "../lib/icons.js";

const ENTRIES = [
  { name: "plan.md", path: "docs/plan.md", status: "modified" },
  { name: "main.rs", path: "src/main.rs", status: "" },
  { name: "parser.rs", path: "src/parser.rs", status: "" },
  { name: "load.py", path: "scripts/load.py", status: "untracked" },
  { name: "data.csv", path: "data/data.csv", status: "" },
  { name: "README.md", path: "README.md", status: "" },
];

function seedIndex(entries = ENTRIES, truncated = false) {
  state.selectedSessionId = "s1";
  state.projectFileIndex = { sessionId: "s1", entries, truncated };
}

beforeEach(() => {
  closeFileMentionAutocomplete();
  document.querySelectorAll("#fileMentionAutocomplete").forEach((el) => el.remove());
  document.querySelectorAll("textarea[data-input='draft']").forEach((el) => el.remove());
  state.attachments = [];
  state.projectFileIndex = null;
  state.selectedSessionId = "s1";
  invokeMock.mockReset();
});

describe("mentionQueryForDraft — when the caret is in a live @token", () => {
  const at = (value, caret) => mentionQueryForDraft(value, caret);

  it("triggers at text start, mid-sentence, and after a slash command", () => {
    expect(at("@doc", 4)).toEqual({ query: "doc", tokenStart: 0, tokenEnd: 4 });
    expect(at("fix @pars", 9)).toEqual({ query: "pars", tokenStart: 4, tokenEnd: 9 });
    expect(at("/goal @plan.md", 14)).toEqual({ query: "plan.md", tokenStart: 6, tokenEnd: 14 });
    // A bare @ (query still empty) opens the picker — that's the entry point.
    expect(at("@", 1)).toEqual({ query: "", tokenStart: 0, tokenEnd: 1 });
  });

  it("defaults the caret to the end of the draft", () => {
    expect(at("@main").query).toBe("main");
  });

  it("does not trigger mid-word (emails, handles) or before the @", () => {
    expect(at("user@host.com", 13)).toBeNull();
    expect(at("a@b", 3)).toBeNull();
    expect(at("@doc", 0)).toBeNull();
    expect(at(null)).toBeNull();
    expect(at("")).toBeNull();
    expect(at("no mentions here", 16)).toBeNull();
  });

  it("closes once the caret leaves the token (whitespace after it)", () => {
    expect(at("@doc is great", 13)).toBeNull();
    expect(at("@doc is @gre", 12)).toEqual({ query: "gre", tokenStart: 8, tokenEnd: 12 });
  });

  it("covers the whole token when the caret sits mid-token", () => {
    // Caret between "do" and "cs": acceptance must replace through token end.
    expect(at("@docs", 3)).toEqual({ query: "do", tokenStart: 0, tokenEnd: 5 });
  });
});

describe("filterFileMentions — ranking", () => {
  it("returns the index order (capped) for an empty query", () => {
    expect(filterFileMentions(ENTRIES, "")).toEqual(ENTRIES.slice(0, 10));
    expect(filterFileMentions(ENTRIES, "", { limit: 2 }).length).toBe(2);
  });

  it("ranks basename prefix > basename contains > path contains", () => {
    const entries = [
      { name: "notes.txt", path: "docs/parser-notes.txt" },
      { name: "my_parser.rs", path: "lib/my_parser.rs" },
      { name: "parser.rs", path: "src/parser.rs" },
    ];
    const paths = filterFileMentions(entries, "pars").map((e) => e.path);
    expect(paths).toEqual(["src/parser.rs", "lib/my_parser.rs", "docs/parser-notes.txt"]);
  });

  it("matches on the full path so dir fragments find nested files", () => {
    const paths = filterFileMentions(ENTRIES, "src/ma").map((e) => e.path);
    expect(paths).toEqual(["src/main.rs"]);
  });

  it("prefers the shorter path within a tier", () => {
    const entries = [
      { name: "x.py", path: "a/very/deeply/nested/x.py" },
      { name: "x.py", path: "x.py" },
    ];
    expect(filterFileMentions(entries, "x").map((e) => e.path)).toEqual(["x.py", "a/very/deeply/nested/x.py"]);
  });

  it("is case-insensitive and returns [] when nothing matches", () => {
    expect(filterFileMentions(ENTRIES, "MAIN").map((e) => e.path)).toEqual(["src/main.rs"]);
    expect(filterFileMentions(ENTRIES, "zzz-nope")).toEqual([]);
    expect(filterFileMentions(null, "x")).toEqual([]);
  });
});

describe("imperative dropdown controller", () => {
  function makeTextarea(value = "@") {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    ta.selectionStart = value.length;
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("opens a listbox anchored to the textarea with the index's first files", () => {
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    expect(fileMentionAutocompleteOpen()).toBe(true);
    const dropdown = document.querySelector("#fileMentionAutocomplete");
    expect(dropdown).not.toBeNull();
    expect(dropdown.getAttribute("role")).toBe("listbox");
    const items = dropdown.querySelectorAll("[data-mention-path]");
    expect(items.length).toBe(6);
    expect(items[0].classList.contains("active")).toBe(true);
    expect(items[0].getAttribute("aria-selected")).toBe("true");
  });

  it("carries each row's full path on its hover title (single-line rows truncate)", () => {
    // Name and directory both ellipsize on the single-line row, so the full
    // path must ride the row's title — visual-audit F-VIS-10.
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    const items = document.querySelectorAll("[data-mention-path]");
    expect(items.length).toBeGreaterThan(0);
    for (const el of items) expect(el.getAttribute("title")).toBe(el.dataset.mentionPath);
  });

  it("renders filetype icons, git-status dots, and the /goal hint on markdown rows", () => {
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    const dropdown = document.querySelector("#fileMentionAutocomplete");
    const md = dropdown.querySelector('[data-mention-path="docs/plan.md"]');
    expect(md.querySelector(".icon-cat--md")).not.toBeNull();
    expect(md.querySelector(".file-mention-hint")).not.toBeNull();
    expect(md.querySelector(".file-mention-status")).not.toBeNull();
    const rust = dropdown.querySelector('[data-mention-path="src/main.rs"]');
    // The tint family is shared with the explorer tree: code rows carry the
    // code tint, and the old file-icon--md name is gone for good.
    expect(rust.querySelector(".icon-cat--code")).not.toBeNull();
    expect(rust.querySelector(".icon-cat--md")).toBeNull();
    expect(dropdown.querySelector(".file-icon--md")).toBeNull();
    expect(rust.querySelector(".file-mention-hint")).toBeNull();
    // Clean files render no status dot.
    expect(rust.querySelector(".file-mention-status")).toBeNull();
    expect(dropdown.querySelector(".file-mention-meta").textContent).toContain("files");
  });

  it("notes a truncated index in the meta row", () => {
    seedIndex(ENTRIES, true);
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    expect(document.querySelector("#fileMentionAutocomplete .file-mention-meta").textContent)
      .toContain("capped");
  });

  it("filters as the token narrows and clamps the active index", () => {
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    moveFileMentionActive(5);
    ta.value = "@main";
    ta.selectionStart = 5;
    openFileMentionAutocomplete(ta);
    const matches = fileMentionAutocompleteMatches();
    expect(matches.map((m) => m.path)).toEqual(["src/main.rs"]);
    expect(fileMentionAutocompleteActiveIndex()).toBe(0);
  });

  it("navigation wraps in both directions", () => {
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    const count = fileMentionAutocompleteMatches().length;
    moveFileMentionActive(1);
    expect(fileMentionAutocompleteActiveIndex()).toBe(1);
    moveFileMentionActive(-2);
    expect(fileMentionAutocompleteActiveIndex()).toBe(count - 1);
  });

  it("accept completes the token, stages the attachment, and closes", () => {
    seedIndex();
    const ta = makeTextarea("fix @pars");
    openFileMentionAutocomplete(ta);
    const accepted = acceptFileMention();
    expect(accepted.path).toBe("src/parser.rs");
    // The prose keeps the readable @path token, with a trailing space.
    expect(ta.value).toBe("fix @src/parser.rs ");
    // The file is staged as an attachment (workspace-relative path).
    expect(state.attachments).toEqual(["src/parser.rs"]);
    expect(fileMentionAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#fileMentionAutocomplete")).toBeNull();
  });

  it("accept replaces the whole token when the caret sits mid-token", () => {
    seedIndex();
    const ta = makeTextarea("@docs");
    ta.selectionStart = 3; // between "do" and "cs"
    openFileMentionAutocomplete(ta);
    acceptFileMention();
    expect(ta.value).toBe("@docs/plan.md ");
  });

  it("accepting the same file twice dedups the staged attachment", () => {
    seedIndex();
    for (const value of ["@plan", "@plan"]) {
      const ta = makeTextarea(value);
      openFileMentionAutocomplete(ta);
      acceptFileMention();
      ta.remove();
    }
    expect(state.attachments).toEqual(["docs/plan.md"]);
  });

  it("a click on a row accepts that file", () => {
    seedIndex();
    const ta = makeTextarea("@load");
    openFileMentionAutocomplete(ta);
    const item = document.querySelector('[data-mention-path="scripts/load.py"]');
    const accepted = fileMentionClick(item);
    expect(accepted.path).toBe("scripts/load.py");
    expect(ta.value).toBe("@scripts/load.py ");
    expect(state.attachments).toEqual(["scripts/load.py"]);
  });

  it("closes when the draft leaves the token or nothing matches", () => {
    seedIndex();
    const ta = makeTextarea("@doc");
    openFileMentionAutocomplete(ta);
    expect(fileMentionAutocompleteOpen()).toBe(true);
    ta.value = "plain text now";
    openFileMentionAutocomplete(ta);
    expect(fileMentionAutocompleteOpen()).toBe(false);
    const ta2 = makeTextarea("@zzz-nope");
    openFileMentionAutocomplete(ta2);
    expect(fileMentionAutocompleteOpen()).toBe(false);
  });

  it("lazy-fetches the index on first open and re-filters when it lands", async () => {
    // No seeded index: the first open kicks off GET /project/files and shows
    // a loading row; when the fetch lands the dropdown re-renders itself.
    state.selectedSessionId = "s1";
    invokeMock.mockImplementation(async (cmd, args) => {
      if (cmd === "gateway_request" && args.path.includes("/project/files")) {
        return { status: 200, body: JSON.stringify({ entries: ENTRIES, truncated: false }) };
      }
      return { status: 200, body: "{}" };
    });
    const ta = makeTextarea("@ma");
    openFileMentionAutocomplete(ta);
    expect(document.querySelector("#fileMentionAutocomplete").textContent).toContain("Loading");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(state.projectFileIndex.sessionId).toBe("s1");
    const paths = fileMentionAutocompleteMatches().map((m) => m.path);
    expect(paths).toEqual(["src/main.rs"]);
    expect(document.querySelector("#fileMentionAutocomplete").textContent).not.toContain("Loading");
  });

  it("keeps a stale index out of another session", () => {
    seedIndex();
    state.selectedSessionId = "s2";
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    // s2 has no index → loading row, not s1's entries.
    expect(document.querySelector("#fileMentionAutocomplete").textContent).toContain("Loading");
  });

  it("flips the dropdown upward when the viewport has no room below the composer", () => {
    // The composer docks at the bottom of the window — a below-the-caret list
    // would open off-screen (the bug report: full-screen app, picker below the
    // visible area). happy-dom does no layout, so the rendered height is
    // stubbed and the dropdown re-rendered; placement must then sit above the
    // caret line. (caretCoordinates measures {0,0} here, so the anchor is the
    // textarea's top edge and the default 18px line height.)
    window.innerHeight = 768;
    seedIndex();
    const ta = makeTextarea("@");
    ta.getBoundingClientRect = () => ({ left: 100, top: 700, bottom: 740, width: 300, height: 40 });
    openFileMentionAutocomplete(ta);
    const dropdown = document.querySelector("#fileMentionAutocomplete");
    Object.defineProperty(dropdown, "offsetHeight", { value: 200, configurable: true });
    openFileMentionAutocomplete(ta);
    expect(parseFloat(dropdown.style.top)).toBe(700 - 4 - 200);
    expect(parseFloat(dropdown.style.maxHeight)).toBeGreaterThan(0);
  });

  it("keeps the dropdown below the caret line when there is room", () => {
    window.innerHeight = 768;
    seedIndex();
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    const dropdown = document.querySelector("#fileMentionAutocomplete");
    Object.defineProperty(dropdown, "offsetHeight", { value: 200, configurable: true });
    openFileMentionAutocomplete(ta);
    // Anchor bottom = textarea top (200) + the default 18px line height.
    expect(parseFloat(dropdown.style.top)).toBe(200 + 18 + 4);
    expect(dropdown.style.maxHeight).toBe("");
  });
});

describe("filetype icon mapping", () => {
  it("maps distinguishing extensions to distinct glyphs", () => {
    // The headline ask: .py vs .csv vs .md must read differently at a glance.
    expect(fileIconNameForPath("scripts/load.py")).toBe("file-code");
    expect(fileIconNameForPath("data/data.csv")).toBe("file-data");
    expect(fileIconNameForPath("docs/plan.md")).toBe("file-md");
    expect(fileIconNameForPath("src/main.rs")).toBe("file-code");
    expect(fileIconNameForPath("img/logo.png")).toBe("file-img");
    expect(fileIconNameForPath("run.sh")).toBe("terminal");
    expect(fileIconNameForPath("notes.txt")).toBe("file-text");
  });

  it("falls back to the generic file glyph and handles extensionless paths", () => {
    expect(fileIconNameForPath("Makefile")).toBe("file");
    expect(fileIconNameForPath("weird.xyz")).toBe("file");
    expect(fileIconNameForPath("")).toBe("file");
  });

  it("renders an svg for every mapped glyph name", () => {
    for (const name of ["file-md", "file-code", "file-data", "file-config", "file-img", "file-text", "terminal", "lock", "file"]) {
      expect(icon(name)).toContain("<svg");
    }
  });

  it("flags markdown paths for the accent tint", () => {
    expect(isMarkdownPath("docs/plan.md")).toBe(true);
    expect(isMarkdownPath("README.markdown")).toBe(true);
    expect(isMarkdownPath("src/main.rs")).toBe(false);
  });
});

describe("acceptFileMention — survives the app's global input listener (wired-app regression)", () => {
  // The QA audit reproduced this live: accepting an @-mention in the real app
  // put the token in the draft but staged NO attachment ("attachments":[] on
  // the wire, no tile). Root cause: the synthetic `input` dispatch inside
  // accept ran the document-level draft listener from actions.js, whose
  // re-filter closed the dropdown mid-acceptance (caret still at the end of
  // the old value read as whitespace-inside-token) — the next line threw on
  // the nulled module state and the staging never ran. The pure-function
  // tests above pass because they never register that listener. This block
  // imports actions.js so the REAL listeners are live, exactly like the app.
  async function wiredTextarea(value) {
    await import("../actions.js");
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    ta.selectionStart = value.length;
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("stages the attachment and completes the token with the listener live", async () => {
    state.selectedSessionId = "s1";
    seedIndex([{ name: "qa-note.txt", path: "qa-note.txt" }]);
    const ta = await wiredTextarea("read @qa");
    openFileMentionAutocomplete(ta);
    const accepted = acceptFileMention();
    expect(accepted?.path).toBe("qa-note.txt");
    expect(ta.value).toBe("read @qa-note.txt ");
    // THE regression: the staged file survives the listener's close.
    expect(state.attachments).toEqual(["qa-note.txt"]);
    // Caret rests past the completed token for continued typing.
    expect(ta.selectionStart).toBe(ta.value.length);
    expect(fileMentionAutocompleteOpen()).toBe(false);
  });

  it("still stages on a click accept with the listener live", async () => {
    state.selectedSessionId = "s1";
    seedIndex([{ name: "notes.md", path: "docs/notes.md" }]);
    const ta = await wiredTextarea("see @no");
    openFileMentionAutocomplete(ta);
    const item = document.querySelector('[data-mention-path="docs/notes.md"]');
    expect(fileMentionClick(item)?.path).toBe("docs/notes.md");
    expect(ta.value).toBe("see @docs/notes.md ");
    expect(state.attachments).toEqual(["docs/notes.md"]);
  });
});

describe("reconcileFileMentionAnchor (F7)", () => {
  function makeTextarea(value = "@") {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    ta.selectionStart = value.length;
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("closes the dropdown once its anchor textarea is detached", () => {
    const ta = makeTextarea("@");
    openFileMentionAutocomplete(ta);
    expect(reconcileFileMentionAnchor()).toBe(false);
    ta.remove();
    expect(reconcileFileMentionAnchor()).toBe(true);
    expect(document.querySelector("#fileMentionAutocomplete")).toBeNull();
  });
});
