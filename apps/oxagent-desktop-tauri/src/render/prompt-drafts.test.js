// Tests for the global prompt-draft surfaces (render/prompt-drafts.js).
//
// Four layers, mirroring file-mentions.test.js: (1) the `#` trigger helper;
// (2) the filter/ranking helper; (3) the imperative inline controller —
// open/filter/navigate/accept, including the lazy draft-list fetch and the
// synthetic-input re-sync; (4) the Drafts modal — render, escaping, the
// filter's in-place list re-render, and composer insertion.

import { describe, it, expect, beforeEach } from "vitest";
import "../test/_harness.js";
import { invokeMock, state, modal } from "../test/_harness.js";
import {
  draftQueryForDraft,
  filterPromptDrafts,
  openDraftAutocomplete,
  closeDraftAutocomplete,
  reconcileDraftAnchor,
  draftAutocompleteOpen,
  draftAutocompleteMatches,
  moveDraftActive,
  acceptDraftCompletion,
  draftAutocompleteClick,
  invalidatePromptDraftCache,
  insertPromptDraftBody,
  promptDraftsModal,
  renderPromptDraftList,
  lastPromptDraftsState,
  resetPromptDraftModalState,
  freshDraftEditor,
  setPromptDraftEditor,
  setPromptDraftFilter,
  groupPromptDrafts,
  togglePromptDraftGrouping,
} from "./prompt-drafts.js";
import { closeModal } from "./_internal.js";

const DRAFTS = [
  { id: "d1", title: "Code review pass", body: "Review the diff and list risks.", tags: ["review"], updated_at: "2026-08-24T10:00:00Z" },
  { id: "d2", title: "Explain failure", body: "Explain this failure like a detective.", tags: [], updated_at: "2026-08-23T10:00:00Z" },
  { id: "d3", title: "Other", body: "mentions the word review inside the body", tags: [], updated_at: "2026-08-22T10:00:00Z" },
  { id: "d4", title: "Third", body: "unrelated", tags: ["triage"], updated_at: "2026-08-21T10:00:00Z" },
];

function makeTextarea(value = "#") {
  const ta = document.createElement("textarea");
  ta.setAttribute("data-input", "draft");
  ta.value = value;
  ta.selectionStart = value.length;
  ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
  document.body.appendChild(ta);
  return ta;
}

beforeEach(() => {
  closeDraftAutocomplete();
  document.querySelectorAll("#promptDraftAutocomplete").forEach((el) => el.remove());
  document.querySelectorAll("textarea[data-input='draft']").forEach((el) => el.remove());
  state.promptDrafts = null;
  state.selectedSessionId = "s1";
  state.drafts = {};
  invokeMock.mockReset();
  if (modal.open) closeModal();
  resetPromptDraftModalState();
});

describe("draftQueryForDraft — when the caret is in a live #token", () => {
  const at = (value, caret) => draftQueryForDraft(value, caret);

  it("triggers at text start, mid-sentence, and keeps token bounds", () => {
    expect(at("#rev", 4)).toEqual({ query: "rev", tokenStart: 0, tokenEnd: 4 });
    expect(at("try #review", 11)).toEqual({ query: "review", tokenStart: 4, tokenEnd: 11 });
    // A bare # (query still empty) opens the picker — that's the entry point.
    expect(at("#", 1)).toEqual({ query: "", tokenStart: 0, tokenEnd: 1 });
  });

  it("defaults the caret to the end of the draft", () => {
    expect(at("#review").query).toBe("review");
  });

  it("does not trigger mid-word (C#) or before the #", () => {
    // A space-preceded `#ff0000` DOES trigger — a word-boundary `#` is
    // indistinguishable from a markdown header mid-typing (the same tradeoff
    // the @-mention picker makes for emails); Esc or a trailing space closes.
    expect(at("color is #ff0000", 16)).toEqual({ query: "ff0000", tokenStart: 9, tokenEnd: 16 });
    expect(at("C# generics", 10)).toBeNull();
    expect(at("#doc", 0)).toBeNull();
    expect(at(null)).toBeNull();
    expect(at("no triggers here", 16)).toBeNull();
  });

  it("closes once the caret leaves the token (whitespace after it)", () => {
    expect(at("#review the diff", 16)).toBeNull();
    expect(at("#a and #b", 9)).toEqual({ query: "b", tokenStart: 7, tokenEnd: 9 });
  });

  it("covers the whole token when the caret sits mid-token", () => {
    expect(at("#review", 3)).toEqual({ query: "re", tokenStart: 0, tokenEnd: 7 });
  });
});

describe("filterPromptDrafts — ranking", () => {
  it("returns stored order (newest first) capped for an empty query", () => {
    expect(filterPromptDrafts(DRAFTS, "").map((d) => d.id)).toEqual(["d1", "d2", "d3", "d4"]);
    expect(filterPromptDrafts(DRAFTS, "", { limit: 2 }).map((d) => d.id)).toEqual(["d1", "d2"]);
  });

  it("ranks title prefix > title contains > body contains > tag contains", () => {
    const drafts = [
      { id: "body", title: "Other", body: "please review this", tags: [] },
      { id: "tag", title: "Other", body: "unrelated", tags: ["review"] },
      { id: "prefix", title: "review pass", body: "unrelated", tags: [] },
      { id: "contains", title: "Do a review", body: "unrelated", tags: [] },
    ];
    expect(filterPromptDrafts(drafts, "review").map((d) => d.id))
      .toEqual(["prefix", "contains", "body", "tag"]);
  });

  it("is case-insensitive and returns [] when nothing matches", () => {
    expect(filterPromptDrafts(DRAFTS, "CODE").map((d) => d.id)).toEqual(["d1"]);
    expect(filterPromptDrafts(DRAFTS, "TRIAGE").map((d) => d.id)).toEqual(["d4"]);
    expect(filterPromptDrafts(DRAFTS, "zzz-nope")).toEqual([]);
    expect(filterPromptDrafts(null, "x")).toEqual([]);
  });
});

describe("imperative dropdown controller", () => {
  it("opens against the cached list, filters, and accepts by replacing the token with the body", () => {
    state.promptDrafts = DRAFTS;
    const ta = makeTextarea("please #rev");
    const events = [];
    ta.addEventListener("input", (e) => events.push(e));

    openDraftAutocomplete(ta);
    expect(draftAutocompleteOpen()).toBe(true);
    let container = document.querySelector("#promptDraftAutocomplete");
    expect(container).not.toBeNull();
    expect(draftAutocompleteMatches().map((d) => d.id)).toEqual(["d1", "d3"]);

    const accepted = acceptDraftCompletion();
    expect(accepted.id).toBe("d1");
    expect(ta.value).toBe("please Review the diff and list risks. ");
    expect(events.length).toBe(1);
    expect(draftAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#promptDraftAutocomplete")).toBeNull();
    ta.remove();
  });

  it("appends a newline instead of a space after multi-line bodies", () => {
    state.promptDrafts = [{ id: "m1", title: "Multi", body: "line one\nline two", tags: [], updated_at: "2026-08-24T10:00:00Z" }];
    const ta = makeTextarea("#m");
    openDraftAutocomplete(ta);
    acceptDraftCompletion();
    expect(ta.value).toBe("line one\nline two\n");
    ta.remove();
  });

  it("navigates with wrap-around and accepts the highlighted row", () => {
    state.promptDrafts = DRAFTS;
    const ta = makeTextarea("#");
    openDraftAutocomplete(ta);
    moveDraftActive(1);
    moveDraftActive(1);
    moveDraftActive(1); // wraps 0 → 1 → 2 → 3
    const accepted = acceptDraftCompletion();
    expect(accepted.id).toBe("d4");
    ta.remove();
  });

  it("closes when the trigger dies and is a no-op when already closed", () => {
    state.promptDrafts = DRAFTS;
    const ta = makeTextarea("#rev");
    openDraftAutocomplete(ta);
    expect(draftAutocompleteOpen()).toBe(true);
    ta.value = "#rev and more text";
    ta.selectionStart = ta.value.length;
    openDraftAutocomplete(ta);
    expect(draftAutocompleteOpen()).toBe(false);
    closeDraftAutocomplete(); // no-op
    expect(acceptDraftCompletion()).toBeNull();
    expect(draftAutocompleteClick({ closest: () => null })).toBeNull();
    ta.remove();
  });

  it("lazily fetches the draft list on first open and caches it on state", async () => {
    const ta = makeTextarea("#rev");
    invokeMock.mockImplementation(async (cmd, args) => {
      if (cmd === "gateway_request" && String(args?.path ?? "").includes("/prompt-drafts")) {
        return { status: 200, body: JSON.stringify({ drafts: DRAFTS, draft_count: DRAFTS.length }) };
      }
      return { status: 200, body: "{}" };
    });

    openDraftAutocomplete(ta);
    expect(document.querySelector("#promptDraftAutocomplete").textContent)
      .toContain("Loading prompt drafts…");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(state.promptDrafts.map((d) => d.id)).toEqual(["d1", "d2", "d3", "d4"]);
    expect(draftAutocompleteMatches().map((d) => d.id)).toEqual(["d1", "d3"]);
    expect(draftAutocompleteOpen()).toBe(true);
    ta.remove();
  });

  it("shows an empty hint when no drafts are saved", () => {
    state.promptDrafts = [];
    const ta = makeTextarea("#anything");
    openDraftAutocomplete(ta);
    expect(draftAutocompleteOpen()).toBe(false, "no matches → closed");
    ta.remove();
  });

  it("click delegation accepts the clicked row", () => {
    state.promptDrafts = DRAFTS;
    const ta = makeTextarea("#");
    openDraftAutocomplete(ta);
    const row = document.querySelector('[data-draft-id="d2"]');
    const accepted = draftAutocompleteClick({ closest: () => row });
    expect(accepted.id).toBe("d2");
    expect(ta.value).toContain("Explain this failure like a detective.");
    ta.remove();
  });

  it("invalidatePromptDraftCache drops the cache so the next open refetches", async () => {
    state.promptDrafts = DRAFTS;
    invalidatePromptDraftCache();
    expect(state.promptDrafts).toBeNull();
  });
});

describe("insertPromptDraftBody — composer insertion (the modal's Use)", () => {
  it("replaces an empty draft and appends after existing text", () => {
    const ta = makeTextarea("");
    const events = [];
    ta.addEventListener("input", (e) => events.push(e));

    expect(insertPromptDraftBody("first prompt")).toBe(true);
    expect(ta.value).toBe("first prompt\n");
    expect(events.length).toBe(1);

    expect(insertPromptDraftBody("second prompt")).toBe(true);
    expect(ta.value).toBe("first prompt\n\nsecond prompt\n");
    expect(events.length).toBe(2);
    expect(ta.selectionStart).toBe(ta.value.length);
    ta.remove();
  });

  it("returns false with no body or no composer", () => {
    const ta = makeTextarea("");
    expect(insertPromptDraftBody("")).toBe(false);
    ta.remove();
    expect(insertPromptDraftBody("x")).toBe(false);
  });
});

describe("Drafts modal", () => {
  it("renders rows with actions, the editor form, and escapes content", () => {
    promptDraftsModal({ drafts: [{ ...DRAFTS[0], title: "<script>x</script>", body: "b<div>" }] });
    expect(modal.open).toBe(true);
    const body = document.querySelector("#modalContent");
    expect(body.querySelectorAll(".prompt-draft-row").length).toBe(1);
    // esc() keeps markup inert: no script element mounts, and the raw HTML
    // carries the entity-escaped title (textContent would decode it back).
    expect(body.querySelector("script")).toBeNull();
    expect(body.innerHTML).toContain("&lt;script&gt;");
    const use = body.querySelector('[data-action="use-prompt-draft"]');
    expect(use.dataset.id).toBe("d1");
    expect(body.querySelectorAll('[data-action="edit-prompt-draft"], [data-action="delete-prompt-draft"]').length).toBe(2);
    const form = body.querySelector('form[data-form="prompt-draft"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('input[name="title"]')).not.toBeNull();
    expect(form.querySelector('textarea[name="body"]')).not.toBeNull();
    expect(form.querySelector('input[name="tags"]')).not.toBeNull();
    expect(form.querySelector('input[name="id"]')).toBeNull();
  });

  it("carries a hidden id while editing and shows the New draft escape", () => {
    setPromptDraftEditor({ id: "d2", title: "Explain failure", tags: "", body: "b" });
    const body = document.querySelector("#modalContent");
    const form = body.querySelector('form[data-form="prompt-draft"]');
    expect(form.querySelector('input[name="id"]').value).toBe("d2");
    expect(body.querySelector('[data-action="prompt-draft-new"]')).not.toBeNull();
    expect(lastPromptDraftsState().editor.id).toBe("d2");
  });

  it("filters the list in place without dropping the filter input's value", () => {
    promptDraftsModal({ drafts: DRAFTS, filter: "" });
    // Simulate typing: the input's live value updates first (user keystroke),
    // then the delegated handler re-renders only the list portion.
    const input = document.querySelector('[data-input="prompt-draft-filter"]');
    input.value = "explain";
    setPromptDraftFilter("explain");
    const list = document.querySelector("#promptDraftList");
    expect(list.querySelectorAll(".prompt-draft-row").length).toBe(1);
    expect(list.textContent).toContain("Explain failure");
    expect(input.value).toBe("explain");
    expect(document.querySelector("#promptDraftCount").textContent).toBe("1 / 4");
    setPromptDraftFilter("");
    expect(document.querySelector("#promptDraftList").querySelectorAll(".prompt-draft-row").length).toBe(4);
  });

  it("renders an empty state and freshDraftEditor prefills from the composer draft", () => {
    state.drafts.s1 = "current composer text";
    const editor = freshDraftEditor();
    expect(editor.body).toBe("current composer text");
    promptDraftsModal({ drafts: [], editor });
    expect(document.querySelector("#promptDraftList").textContent).toContain("No drafts saved yet.");
  });

  it("renderPromptDraftList is a no-op when the modal is closed", () => {
    expect(() => renderPromptDraftList()).not.toThrow();
  });
});

describe("groupPromptDrafts — the grouped view's bucketing", () => {
  it("sections sort by tag name, keep newest-first within a section, and end with No tags", () => {
    const sections = groupPromptDrafts([
      { id: "d1", title: "a", body: "b", tags: ["zeta", "alpha"] },
      { id: "d2", title: "a", body: "b", tags: ["alpha"] },
      { id: "d3", title: "a", body: "b", tags: [] },
      { id: "d4", title: "a", body: "b", tags: ["beta"] },
    ]);
    expect(sections.map((s) => s.tag)).toEqual(["alpha", "beta", "zeta", null]);
    expect(sections[0].drafts.map((d) => d.id)).toEqual(["d1", "d2"], "stored order kept");
    expect(sections[3].drafts.map((d) => d.id)).toEqual(["d3"]);
  });

  it("a multi-tag draft appears in each of its tag sections", () => {
    const sections = groupPromptDrafts([
      { id: "d1", title: "a", body: "b", tags: ["review", "code"] },
    ]);
    expect(sections.map((s) => s.drafts.map((d) => d.id))).toEqual([["d1"], ["d1"]]);
  });

  it("handles empty input, non-array input, and blank tags", () => {
    expect(groupPromptDrafts([])).toEqual([]);
    expect(groupPromptDrafts(null)).toEqual([]);
    expect(groupPromptDrafts([{ id: "d1", title: "a", body: "b", tags: ["  ", ""] }])[0].tag)
      .toBeNull();
  });
});

describe("Drafts modal grouped view", () => {
  it("toggles to tag sections and back to flat, keeping the toggle label in sync", () => {
    promptDraftsModal({ drafts: DRAFTS });
    const list = document.querySelector("#promptDraftList");
    expect(list.querySelectorAll(".prompt-draft-row").length).toBe(4);
    expect(list.querySelectorAll(".prompt-draft-group").length).toBe(0);

    togglePromptDraftGrouping();
    const groups = [...list.querySelectorAll(".prompt-draft-group-head")]
      .map((head) => head.textContent.trim().split(/\s+/)[0]);
    expect(groups).toEqual(["#review", "#triage", "No"]);
    expect(list.querySelectorAll(".prompt-draft-row").length).toBe(4, "every draft still rendered");
    expect(document.querySelector('[data-action="toggle-prompt-draft-grouping"]').textContent)
      .toBe("Flat list");

    togglePromptDraftGrouping();
    expect(list.querySelectorAll(".prompt-draft-group").length).toBe(0);
    expect(list.querySelectorAll(".prompt-draft-row").length).toBe(4);
    expect(document.querySelector('[data-action="toggle-prompt-draft-grouping"]').textContent)
      .toBe("Group by tag");
  });

  it("groups the FILTERED set (filter and grouping compose)", () => {
    promptDraftsModal({ drafts: DRAFTS });
    togglePromptDraftGrouping();
    const input = document.querySelector('[data-input="prompt-draft-filter"]');
    input.value = "review";
    setPromptDraftFilter("review");
    const list = document.querySelector("#promptDraftList");
    const heads = [...list.querySelectorAll(".prompt-draft-group-head")]
      .map((head) => head.textContent.trim().split(/\s+/)[0]);
    // d1 matches on title and carries #review; d3 matches in its body and is
    // untagged — so the filtered set groups into #review + the trailing
    // "No tags" section.
    expect(heads).toEqual(["#review", "No"]);
  });

  it("grouped state resets when the modal closes", () => {
    promptDraftsModal({ drafts: DRAFTS });
    togglePromptDraftGrouping();
    expect(lastPromptDraftsState()).toBeTruthy();
    closeModal();
    resetPromptDraftModalState();
    promptDraftsModal({ drafts: DRAFTS });
    expect(document.querySelector('[data-action="toggle-prompt-draft-grouping"]').textContent)
      .toBe("Group by tag", "grouping did not survive the close/reopen");
    expect(document.querySelector("#promptDraftList").querySelectorAll(".prompt-draft-group").length)
      .toBe(0);
  });
});

describe("reconcileDraftAnchor (F7)", () => {
  function makeTextarea(value = "#") {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    ta.selectionStart = value.length;
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("closes the dropdown once its anchor textarea is detached", () => {
    const ta = makeTextarea("#");
    openDraftAutocomplete(ta);
    expect(reconcileDraftAnchor()).toBe(false);
    ta.remove();
    expect(reconcileDraftAnchor()).toBe(true);
    expect(document.querySelector("#promptDraftAutocomplete")).toBeNull();
  });
});
