// Tests for the transcript's category groups — consecutive same-category tool
// calls folding under one labeled row ("Explore · 2 files · 1 search", "Build
// · 3 edits +21 −0"). Pins the category table, the run-splitting rules, the
// count summaries, and the DOM contract: the group row carries the
// family-hued identity mark and the summed stat, and the children keep their
// own full cells on the left rail.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { applyToolRowGroups } from "../state.js";
import {
  toolCategoryOf,
  toolGroupIdentity,
  toolGroupSummary,
  toolGroupDiffStat,
  toolGroupFailureCount,
  groupToolBlocks,
} from "./tool-group.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("toolCategoryOf", () => {
  it("maps the explore and build families", () => {
    for (const name of ["read", "grep", "glob", "view_image", "listen_audio"]) {
      expect(toolCategoryOf(name)).toBe("explore");
    }
    for (const name of ["edit", "write", "patch", "apply_patch", "workspace_patch"]) {
      expect(toolCategoryOf(name)).toBe("build");
    }
  });

  it("never groups runs, moments, surfaces, escalations, MCP, or unknown names", () => {
    for (const name of ["process_exec", "web_fetch", "web_search", "question", "canvas", "skill_load", "todo", "enter_plan_mode", "consult", "swarm_spawn", "benchmark_query", "project_memory", "mcp__fs__read_file", "brand_new_tool", ""]) {
      expect(toolCategoryOf(name)).toBeNull();
    }
  });
});

function toolBlock(id, name, args, result) {
  return {
    kind: "tool",
    toolCall: { id, name, arguments: args },
    result: result ?? { tool_results: [{ output: "ok" }] },
    pending: false,
    messageIndex: 0,
  };
}

describe("groupToolBlocks", () => {
  it("folds a run of two or more same-category calls into one group", () => {
    const blocks = [
      toolBlock("a", "read", { path: "README.md" }),
      toolBlock("b", "grep", { query: "foo" }),
    ];
    const grouped = groupToolBlocks(blocks);
    expect(grouped.length).toBe(1);
    expect(grouped[0].kind).toBe("tool-group");
    expect(grouped[0].category).toBe("explore");
    expect(grouped[0].calls.length).toBe(2);
  });

  it("keeps a single call flat — one read is one row, as before", () => {
    const blocks = [toolBlock("a", "read", { path: "README.md" })];
    expect(groupToolBlocks(blocks)).toEqual(blocks);
  });

  it("splits on a category change — two groups, never a merged one", () => {
    const blocks = [
      toolBlock("a", "read", { path: "a.rs" }),
      toolBlock("b", "read", { path: "b.rs" }),
      toolBlock("c", "edit", { path: "c.rs" }),
      toolBlock("d", "write", { path: "d.rs" }),
    ];
    const grouped = groupToolBlocks(blocks);
    expect(grouped.length).toBe(2);
    expect(grouped[0].category).toBe("explore");
    expect(grouped[0].calls.length).toBe(2);
    expect(grouped[1].category).toBe("build");
    expect(grouped[1].calls.length).toBe(2);
  });

  it("a non-tool block breaks the run and still renders", () => {
    const message = { kind: "message", message: { role: "assistant", content: "thinking" }, messageIndex: 0 };
    const blocks = [
      toolBlock("a", "read", { path: "a.rs" }),
      message,
      toolBlock("b", "read", { path: "b.rs" }),
    ];
    const grouped = groupToolBlocks(blocks);
    expect(grouped.length).toBe(3);
    expect(grouped[1]).toBe(message);
    expect(grouped.every((b) => b.kind !== "tool-group")).toBe(true);
  });

  it("never groups tools without a category", () => {
    const blocks = [
      toolBlock("a", "question", {}),
      toolBlock("b", "question", {}),
    ];
    expect(groupToolBlocks(blocks)).toEqual(blocks);
  });
});

describe("toolGroupSummary", () => {
  it("buckets explore by noun — files, images, searches, lists", () => {
    const calls = [
      toolBlock("a", "read", { path: "README.md" }),
      toolBlock("b", "read", { path: "src/lib.rs" }),
      toolBlock("c", "grep", { query: "foo" }),
    ];
    expect(toolGroupSummary("explore", calls)).toBe("2 files · 1 search");
  });

  it("a read's operation re-buckets it: pattern → search, no path → list", () => {
    const calls = [
      toolBlock("a", "read", { pattern: "fn main" }),
      toolBlock("b", "read", {}),
      toolBlock("c", "glob", { pattern: "**/*.rs" }),
    ];
    expect(toolGroupSummary("explore", calls)).toBe("1 search · 2 lists");
  });

  it("counts images", () => {
    expect(toolGroupSummary("explore", [toolBlock("a", "view_image", { path: "x.png" })])).toBe("1 image");
  });

  it("counts heard clips apart from images", () => {
    // A `listen_audio` call is explore work, but its noun is the clip the
    // model heard — folding it into "images" would misreport what happened.
    const calls = [
      toolBlock("a", "listen_audio", { path: "sfx/hit.wav" }),
      toolBlock("b", "listen_audio", { path: "sfx/pad.wav" }),
      toolBlock("c", "view_image", { path: "x.png" }),
    ];
    expect(toolGroupSummary("explore", calls)).toBe("1 image · 2 clips");
  });

  it("names the build shape", () => {
    expect(toolGroupSummary("build", [toolBlock("a", "edit", {}), toolBlock("b", "write", {}), toolBlock("c", "edit", {})])).toBe("3 edits");
  });
});

describe("toolGroupDiffStat", () => {
  it("sums the children's unified file_diffs for build groups", () => {
    const calls = [
      toolBlock("a", "edit", { path: "a.rs" }, { tool_results: [{ data: { file_diffs: [{ path: "a.rs", diff: "@@ -1,3 +1,3 @@\n-old one\n+new one\n context\n" }] } }] }),
      toolBlock("b", "write", { path: "b.rs" }, { tool_results: [{ data: { file_diffs: [{ path: "b.rs", diff: "+fresh\n+lines\n" }] } }] }),
    ];
    expect(toolGroupDiffStat("build", calls)).toEqual({ added: 3, removed: 1 });
  });

  it("falls back to the args estimate where no diffs landed", () => {
    const calls = [toolBlock("a", "edit", { path: "a.rs", old_text: "one\ntwo", new_text: "one\ntwo\nthree" })];
    expect(toolGroupDiffStat("build", calls)).toEqual({ added: 3, removed: 2 });
  });

  it("is null for non-build groups and for nothing-to-count", () => {
    expect(toolGroupDiffStat("explore", [toolBlock("a", "read", {}), toolBlock("b", "read", {})])).toBeNull();
    expect(toolGroupDiffStat("build", [toolBlock("a", "edit", {}), toolBlock("b", "edit", {})])).toBeNull();
  });
});

describe("toolGroupFailureCount", () => {
  it("counts children whose result carries an error", () => {
    const calls = [
      toolBlock("a", "read", {}),
      toolBlock("b", "grep", {}, { tool_results: [{ error: "no such file" }] }),
      toolBlock("c", "glob", {}, { tool_results: [{ error: "denied" }] }),
    ];
    expect(toolGroupFailureCount(calls)).toBe(2);
  });
});

describe("toolGroupIdentity", () => {
  it("gives each category a label, glyph, and family-hue modifier that exists in CSS", () => {
    expect(toolGroupIdentity("explore")).toMatchObject({ label: "Explore", glyph: "search", modifier: "read" });
    expect(toolGroupIdentity("build")).toMatchObject({ label: "Build", glyph: "diff", modifier: "patch" });
    expect(toolGroupIdentity("mystery")).toBeNull();
  });
});

function assistantWithCalls(calls) {
  return { role: "assistant", content: "", tool_calls: calls.map(({ id, name, arguments: args }) => ({ id, name, arguments: args })) };
}

function toolResult(id, name) {
  return { role: "tool", tool_call_id: id, tool_results: [{ tool_name: name, output: "ok" }] };
}

describe("transcript integration", () => {
  it("renders an explore run as one labeled group row with the children inside", () => {
    state.history = [
      assistantWithCalls([
        { id: "c1", name: "read", arguments: { path: "README.md" } },
        { id: "c2", name: "read", arguments: { path: "src/lib.rs" } },
        { id: "c3", name: "grep", arguments: { query: "foo" } },
      ]),
      toolResult("c1", "read"),
      toolResult("c2", "read"),
      toolResult("c3", "grep"),
    ];
    renderChat();
    const group = chat.querySelector(".tool-call--group");
    expect(group).toBeTruthy();
    expect(group.querySelector(".tc-group-label").textContent).toBe("Explore");
    expect(group.querySelector(".tc-group-count").textContent).toBe("2 files · 1 search");
    // The family-hued identity mark rides the summary.
    expect(group.querySelector("summary .tc-id--read")).toBeTruthy();
    // The children keep their own full cells on the rail.
    expect(group.querySelectorAll(".tc-group-children > .tool-call").length).toBe(3);
    // No sibling flat cells leaked beside the group.
    expect(chat.querySelectorAll(".message-list > .tool-call:not(.tool-call--group)").length).toBe(0);
  });

  it("renders a build run with the summed stat on the collapsed row", () => {
    state.history = [
      assistantWithCalls([
        { id: "e1", name: "edit", arguments: { path: "a.rs" } },
        { id: "e2", name: "write", arguments: { path: "b.rs" } },
      ]),
      { role: "tool", tool_call_id: "e1", tool_results: [{ tool_name: "edit", output: "ok", data: { file_diffs: [{ path: "a.rs", diff: "-old\n+new\n" }] } }] },
      { role: "tool", tool_call_id: "e2", tool_results: [{ tool_name: "write", output: "ok", data: { file_diffs: [{ path: "b.rs", diff: "+one\n+two\n" }] } }] },
    ];
    renderChat();
    const group = chat.querySelector(".tool-call--group");
    expect(group).toBeTruthy();
    expect(group.querySelector(".tc-group-label").textContent).toBe("Build");
    expect(group.querySelector(".tc-group-count").textContent).toBe("2 edits");
    expect(group.querySelector(".tc-diff-stat").textContent).toContain("+3");
    expect(group.querySelector(".tc-diff-stat").textContent).toContain("-1");
    expect(group.querySelector("summary .tc-id--patch")).toBeTruthy();
    expect(group.querySelectorAll(".tc-group-children > .tool-call").length).toBe(2);
  });

  it("a lone call still renders flat, and a failed child names itself on the summary", () => {
    // The break must sit BETWEEN the calls — the second turn's prose is what
    // separates c1 from c2 in the flattened block list (its owner emits the
    // message block ahead of its own calls).
    state.history = [
      assistantWithCalls([
        { id: "c1", name: "read", arguments: { path: "README.md" } },
      ]),
      toolResult("c1", "read"),
      { role: "assistant", content: "Now narrowing the search.", tool_calls: [
        { id: "c2", name: "grep", arguments: { query: "x" } },
        { id: "c3", name: "grep", arguments: { query: "y" } },
      ] },
      toolResult("c2", "grep"),
      { role: "tool", tool_call_id: "c3", tool_results: [{ tool_name: "grep", error: "denied" }] },
    ];
    renderChat();
    expect(chat.querySelector(".tool-call:not(.tool-call--group)")).toBeTruthy();
    const group = chat.querySelector(".tool-call--group");
    expect(group).toBeTruthy();
    expect(group.querySelector(".tc-group-count").textContent).toBe("2 searches");
    expect(group.querySelector(".tc-group-failed").textContent).toBe("1 failed");
  });

  it("the toggle off restores the flat per-call wall", () => {
    state.toolRowGroups = false;
    state.history = [
      assistantWithCalls([
        { id: "c1", name: "read", arguments: { path: "README.md" } },
        { id: "c2", name: "read", arguments: { path: "src/lib.rs" } },
        { id: "c3", name: "grep", arguments: { query: "foo" } },
      ]),
      toolResult("c1", "read"),
      toolResult("c2", "read"),
      toolResult("c3", "grep"),
    ];
    renderChat();
    expect(chat.querySelector(".tool-call--group")).toBeNull();
    expect(chat.querySelectorAll(".message-list > .tool-call").length).toBe(3);
    state.toolRowGroups = true;
    renderChat();
    expect(chat.querySelector(".tool-call--group")).toBeTruthy();
  });
});

describe("applyToolRowGroups", () => {
  it("persists on/off and resolves both boolean and wire forms", () => {
    applyToolRowGroups("off");
    expect(state.toolRowGroups).toBe(false);
    expect(localStorage.getItem("oxagent.toolRowGroups")).toBe("off");
    applyToolRowGroups(true);
    expect(state.toolRowGroups).toBe(true);
    expect(localStorage.getItem("oxagent.toolRowGroups")).toBe("on");
    applyToolRowGroups("on");
    expect(state.toolRowGroups).toBe(true);
    // Absent key = the shipped default: folded.
    localStorage.removeItem("oxagent.toolRowGroups");
    applyToolRowGroups();
    expect(state.toolRowGroups).toBe(true);
  });
});
