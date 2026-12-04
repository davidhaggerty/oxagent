// Tests for tool-call cell bodies that would otherwise read as empty: a
// silent command success (`node --check` prints nothing) must expand to
// "exited N — no output" instead of a bare "no output recorded" placeholder,
// in both the persisted transcript and the live row renderer. Regresses the
// reviewed chat logs where dozens of silent `node --check` / probe rows gave
// a click onto nothing.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { liveToolRow, toolIdentityMark } from "./tool-row.js";
import { applyVerboseToolRows } from "../state.js";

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

function assistantWithCall(id, name, args) {
  return {
    role: "assistant",
    content: "",
    tool_calls: [{ id, name, arguments: args }],
  };
}

function toolResult(id, name, output, data, error = null) {
  return {
    role: "tool",
    content: output,
    tool_call_id: id,
    tool_results: [{ tool_name: name, output, error, data }],
  };
}

function renderCellBody() {
  renderChat();
  const cell = chat.querySelector(".tool-call");
  expect(cell).toBeTruthy();
  return cell.innerHTML;
}

describe("persisted tool cells", () => {
  it("renders a silent success as exited-0 instead of an empty body", () => {
    state.history = [
      assistantWithCall("c1", "process_exec", { command: "node", args: ["--check", "src/main.js"] }),
      // The runner persists the "(no output)" wire marker on the message
      // content; the structured data carries the exit evidence.
      toolResult("c1", "process_exec", "(no output)", { exit_code: 0, success: true, duration_ms: 120 }),
    ];
    const body = renderCellBody();
    expect(body).toContain("exited 0 — no output");
    expect(body).not.toContain("(no output)");
  });

  it("renders a silent failure exit code alongside the error line", () => {
    state.history = [
      assistantWithCall("c2", "process_exec", { command: "ls", args: ["absent"] }),
      {
        role: "tool",
        content: "",
        tool_call_id: "c2",
        tool_results: [{
          tool_name: "process_exec",
          output: "",
          error: "Command 'ls' exited with code 1",
          data: { exit_code: 1, success: false, duration_ms: 30 },
        }],
      },
    ];
    const body = renderCellBody();
    expect(body).toContain("exited 1 — no output");
    expect(body).toContain("exited with code 1");
  });

  it("keeps real output verbatim and adds no exit line", () => {
    state.history = [
      assistantWithCall("c3", "process_exec", { command: "echo", args: ["hello"] }),
      toolResult("c3", "process_exec", "hello", { exit_code: 0, success: true, duration_ms: 5 }),
    ];
    const body = renderCellBody();
    expect(body).toContain("hello");
    expect(body).not.toContain("exited 0");
  });

  it("keeps the no-output placeholder when the row has no exit evidence", () => {
    state.history = [
      assistantWithCall("c4", "glob", { pattern: "src/**/*.js" }),
      toolResult("c4", "glob", "", null),
    ];
    const body = renderCellBody();
    expect(body).toContain("no output recorded");
    expect(body).not.toContain("exited");
  });
});

describe("live tool rows", () => {
  it("shows the exit line for a silent success", () => {
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_1",
      name: "process_exec",
      argumentsJson: JSON.stringify({ command: "node", args: ["--check", "src/main.js"] }),
      error: null,
      outputPreview: "",
      success: true,
      durationMs: 42,
      exit_code: 0,
      done: true,
    }, "s1");
    expect(row).toContain("exited 0 — no output");
  });

  it("adds no exit line when no exit code is known", () => {
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_2",
      name: "read",
      argumentsJson: JSON.stringify({ path: "src/main.js" }),
      error: null,
      outputPreview: "",
      success: true,
      durationMs: 7,
      exit_code: null,
      done: true,
    }, "s1");
    expect(row).not.toContain("exited");
    expect(row).toContain("tc-args");
  });

  it("falls back to the placeholder when nothing at all is known", () => {
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_3",
      name: "read",
      argumentsJson: null,
      error: null,
      outputPreview: "",
      success: true,
      durationMs: 7,
      exit_code: null,
      done: true,
    }, "s1");
    expect(row).toContain("no output recorded");
  });
});

describe("tool-name badge and verbose rows", () => {
  const doneRow = (name, args) => ({
    kind: "tool",
    toolCallId: `call_${name}`,
    name,
    argumentsJson: JSON.stringify(args),
    error: null,
    outputPreview: "",
    success: true,
    durationMs: 5,
    done: true,
  });

  beforeEach(() => {
    state.verboseToolRows = false;
  });

  it("badges the raw tool name when the human verb hides it", () => {
    const row = liveToolRow(doneRow("grep", { query: "ERR-\\d{4}" }), "s1");
    expect(row).toContain("searched");
    expect(row).toContain('<span class="tc-tool">grep</span>');
  });

  it("does not duplicate the name when the verb already is the name", () => {
    const row = liveToolRow(doneRow("mcp_probe", { input: "x" }), "s1");
    expect(row).toContain("mcp_probe");
    expect(row).not.toContain("tc-tool");
  });

  it("keeps every row collapsed by default — failures ride the affordance, not force-open", () => {
    const ok = liveToolRow(doneRow("grep", { query: "x" }), "s1");
    expect(ok).not.toContain("<details class=\"tool-call tool-call--live\" open");
    // Contract: a failure never force-opens the row;
    // its reason rides the dotted-underline affordance in the summary.
    const failed = liveToolRow({ ...doneRow("grep", { query: "x" }), success: false, error: "no match context" }, "s1");
    expect(failed).not.toContain(" open");
    expect(failed).toContain('class="tc-fail-word"');
    expect(failed).toContain('title="no match context"');
  });

  it("opens every row when verbose tool rows is on", () => {
    state.verboseToolRows = true;
    const ok = liveToolRow(doneRow("glob", { pattern: "**/*.rs" }), "s1");
    expect(ok).toContain(" open");
  });

  it("persists the verbose preference through the applier", () => {
    applyVerboseToolRows(true);
    expect(state.verboseToolRows).toBe(true);
    expect(localStorage.getItem("oxagent.verboseToolRows")).toBe("on");
    applyVerboseToolRows(false);
    expect(state.verboseToolRows).toBe(false);
    expect(localStorage.getItem("oxagent.verboseToolRows")).toBe("off");
  });
});

// A file a patch call wrote is the one target in a transcript worth clicking:
// the change is what the operator wants, and it is not visible in the tool's
// one-line output. The chip opens the Review tab on that path.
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

describe("patch-call file targets", () => {
  it("makes an edit's target a button that opens its diff", () => {
    state.history = [
      assistantWithCall("e1", "edit", { path: "src/main.rs", old_string: "old", new_string: "new" }),
      toolResult("e1", "edit", "Edit applied: update src/main.rs (1 replacement(s), Exact)", {
        applied: true,
        changed_files: ["src/main.rs: 20 -> 20 bytes"],
        changed_paths: ["src/main.rs"],
      }),
    ];
    const body = renderCellBody();
    expect(body).toContain('data-action="open-workspace-path"');
    expect(body).toContain('data-mode="diff"');
    expect(body).toContain('data-path="src/main.rs"');
    // The chip keeps the full target in a title: it ellipsizes past 60ch.
    expect(body).toContain('title="Show the change to src/main.rs"');
    // Both places the file is named — the summary line and the Produced row —
    // are clickable, and neither is a dead end.
    expect(body.match(/data-action="open-workspace-path"/g).length).toBe(2);
    // Both carry the call id too: the Review tab answers the click from the
    // call's own persisted diff, and the id is how it finds that diff.
    expect(body.match(/data-call-id="e1"/g).length).toBe(2);
  });

  it("renders the call's own diff in place of the tool's prose", () => {
    state.history = [
      assistantWithCall("e2", "edit", { path: "src/main.rs", old_string: "old", new_string: "new" }),
      toolResult("e2", "edit", "Edit applied: update src/main.rs (1 replacement(s), Exact)", {
        applied: true,
        changed_files: ["src/main.rs: 20 -> 20 bytes"],
        file_diffs: [{ path: "src/main.rs", diff: ENGINE_DIFF, truncated: false }],
      }),
    ];
    const body = renderCellBody();
    expect(body).toContain("tc-diff");
    expect(body).toContain("diff-line--add");
    expect(body).toContain("diff-line--delete");
    // The tool's own output (summaries + any lint section) stays — the diff is
    // added evidence, not a replacement for the record of what ran.
    expect(body).toContain("Edit applied");
  });

  it("leaves a read's target opening the file, and a command's as text", () => {
    state.history = [
      assistantWithCall("r1", "read", { path: "src/lib.rs" }),
      toolResult("r1", "read", "fn main() {}", null),
    ];
    const readBody = renderCellBody();
    expect(readBody).toContain('data-mode="file"');
    expect(readBody).toContain('data-path="src/lib.rs"');

    state.history = [
      assistantWithCall("x1", "process_exec", { command: "cargo test" }),
      toolResult("x1", "process_exec", "ok", { exit_code: 0 }),
    ];
    const execBody = renderCellBody();
    expect(execBody).not.toContain("open-workspace-path");
    expect(execBody).toContain("cargo test");
  });

  it("keeps a directory-scoped read as plain text", () => {
    // `read` with a list operation names a directory, and the Files tab can
    // only show a file — the chip would open an error panel.
    state.history = [
      assistantWithCall("r2", "read", { operation: "list", path: "src" }),
      toolResult("r2", "read", "src/main.rs\nsrc/lib.rs", null),
    ];
    const body = renderCellBody();
    expect(body).not.toContain("open-workspace-path");
  });

  it("makes a viewed image's target open it in the Files panel", () => {
    // The row reads "Viewed image '.oxagent/artifacts/chart-dark.png'"; the
    // image itself is one click away — the Files tab's viewer renders it from
    // the raw-bytes route.
    state.history = [
      assistantWithCall("v1", "view_image", { path: ".oxagent/artifacts/chart-dark.png" }),
      toolResult(
        "v1",
        "view_image",
        "Viewed image '.oxagent/artifacts/chart-dark.png' (68593 bytes, image/png)",
        { images: ["data:image/png;base64,AAECAw=="] },
      ),
    ];
    const body = renderCellBody();
    expect(body).toContain('data-action="open-workspace-path"');
    expect(body).toContain('data-mode="file"');
    expect(body).toContain('data-path=".oxagent/artifacts/chart-dark.png"');
    expect(body).toContain('title="Open .oxagent/artifacts/chart-dark.png"');
    // Prose, not the raw tool name — the same verb map `read`/`grep` ride.
    expect(body).toContain("viewed image");
    // The raw name appears only in its badge (the identity policy: the wire
    // name is always available, never the row's prose).
    expect(body).toContain('<span class="tc-tool">view_image</span>');
    expect(body).not.toMatch(/tc-verb-text">view_image</);
  });
});

// The running sweep: the WHOLE running label group — identity
// glyph, raw name, verb, target, stat chip — travels as ONE unit, via the
// compositor-only band the live reasoning preview uses, widened to the
// row's identity.
// Contract update: the verb's own clip-text sweep is gone from
// tool rows — background-position on clipped text re-rasterizes the glyphs
// every frame in WKWebView, and the identity hue + stat ink must stay flat
// underneath a passing band.
describe("liveToolRow — running sweep unit", () => {
  const runningEdit = {
    kind: "tool", toolCallId: "t1", name: "edit", summary: "",
    argumentsJson: JSON.stringify({ path: "src/a.rs", old_text: "one\ntwo\n", new_text: "one\ntwo\nthree\nfour\n" }),
    done: false,
  };

  it("wraps the running label group — identity through stat — in one unit", () => {
    const row = liveToolRow(runningEdit, "s1");
    expect(row).toContain('class="tc-run-unit"');
    const unit = row.slice(row.indexOf('class="tc-run-unit"'));
    expect(unit).toContain("tc-id--");
    expect(unit.indexOf("tc-tool")).toBeGreaterThan(unit.indexOf("tc-id--"));
    expect(unit.indexOf("tc-verb-text")).toBeGreaterThan(unit.indexOf("tc-tool"));
    expect(unit.indexOf("tc-diff-stat")).toBeGreaterThan(unit.indexOf("tc-verb-text"));
  });

  it("keeps the motion off the verb's clip-text", () => {
    const row = liveToolRow(runningEdit, "s1");
    expect(row).not.toContain("tc-verb-text sweep-text");
    expect(row).toContain("tc-run-unit");
  });

  it("leaves settled rows flat", () => {
    const row = liveToolRow(
      { ...runningEdit, done: true, success: true, durationMs: 1200, outputPreview: "ok" },
      "s1",
    );
    expect(row).not.toContain("tc-run-unit");
    expect(row).not.toContain("sweep-text");
    expect(row).toContain("edited");
  });
});

// Per-tool identity: a row leads with the tool's own
// glyph in its family hue; status stays orthogonal (the ✗ keeps tc-fail).
describe("tool rows — identity marks", () => {
  const doneRow = (name, args) => ({
    kind: "tool",
    toolCallId: `call_${name}`,
    name,
    argumentsJson: JSON.stringify(args),
    error: null,
    outputPreview: "",
    success: true,
    durationMs: 5,
    done: true,
  });

  it("leads a live row with the tool's glyph in its family hue", () => {
    const row = liveToolRow(doneRow("process_exec", { command: "cargo test" }), "s1");
    expect(row).toContain('class="tc-id tc-id--exec" title="process_exec"');
  });

  it("keeps failed rows reading as failed — the ✗ keeps its status class", () => {
    const row = liveToolRow({ ...doneRow("grep", { query: "x" }), success: false, error: "nope" }, "s1");
    expect(row).toContain("tc-fail");
    expect(row).toContain('class="tc-id tc-id--grep"');
  });

  it("decodes an MCP row to MCP · server · tool with the raw name as badge", () => {
    const row = liveToolRow(doneRow("mcp__github__search_repos", { query: "x" }), "s1");
    // Contract update: hover decodes the wire name to the
    // server-hue legend instead of repeating what the badge already says.
    expect(row).toMatch(/class="tc-id tc-id--mcp-\d" title="MCP server: github \(hue slot \d\)"/);
    expect(row).toContain("MCP · <span class=\"tc-mcp-server\">github</span> · search repos");
    expect(row).toContain('<span class="tc-tool">mcp__github__search_repos</span>');
  });

  it("badges a persisted cell with the raw tool name and its identity mark", () => {
    // A legacy persisted row can carry no arguments at all — it still gets an
    // identity mark and its raw-name badge, just without a per-skill hue it
    // has no name to derive one from.
    state.history = [
      assistantWithCall("i1", "skill_load", {}),
      toolResult("i1", "skill_load", "loaded", null),
    ];
    const body = renderCellBody();
    expect(body).toContain('class="tc-id tc-id--skill" title="skill_load"');
    expect(body).toContain('<span class="tc-tool">skill_load</span>');
  });

  it("names the loaded skill and wears that skill's own hue (ZCode parity)", () => {
    // skill_load's arguments carry the skill under `name`, which the target
    // resolver never read — so the row rendered `skill_load` with an EMPTY
    // target and every skill looked identical. ZCode gives each official
    // plugin a display name + its own icon
    // (official-plugin-definitions.ts); here that is the skill's name in a
    // stable per-skill hue, on both the glyph and the title.
    const { skillHueToken } = require("../lib/tool-style.js");
    state.history = [
      assistantWithCall("i3", "skill_load", { name: "code-review" }),
      toolResult("i3", "skill_load", "loaded", null),
    ];
    const body = renderCellBody();
    const slot = skillHueToken("code-review").replace("--tool-", "");
    expect(body).toContain(`class="tc-id tc-id--${slot}" title="Skill: code-review"`);
    expect(body).toContain("loaded skill");
    expect(body).toContain("code-review");
    // The raw wire name still rides along — an operator debugging surface
    // choice must never have to expand the row to learn which tool ran.
    expect(body).toContain('<span class="tc-tool">skill_load</span>');
  });

  it("gives a persisted cell its identity mark even for unknown tools", () => {
    state.history = [
      assistantWithCall("i2", "future_tool", { input: "x" }),
      toolResult("i2", "future_tool", "ok", null),
    ];
    const body = renderCellBody();
    expect(body).toContain('class="tc-id tc-id--other" title="future_tool"');
    expect(body).toContain('<span class="tc-tool">future_tool</span>');
  });
});

describe("diff stat chips", () => {
  it("shows the exact +N -N from the result's file_diffs on a persisted patch row", () => {
    state.history = [
      assistantWithCall("c1", "workspace_patch", {
        operations: [{ op: "update", path: "src/a.rs", old_text: "z", new_text: "z" }],
      }),
      toolResult("c1", "workspace_patch", "patched", {
        file_diffs: [{ diff: "--- a\n+++ b\n@@ -1,2 +1,2 @@\n keep\n-gone\n-gone2\n+here\n+here2\n+here3" }],
      }),
    ];
    const body = renderCellBody();
    expect(body).toContain('class="tc-diff-stat"');
    expect(body).toContain('class="tc-diff-add" title="+3 lines added"');
    expect(body).toContain('class="tc-diff-rem" title="-2 lines removed"');
  });

  it("suppresses the chip when the patch ran but changed nothing — even though args would estimate", () => {
    state.history = [
      assistantWithCall("c1", "workspace_patch", {
        operations: [{ op: "update", path: "src/a.rs", old_text: "same\ntext", new_text: "same\ntext" }],
      }),
      toolResult("c1", "workspace_patch", "no changes", { file_diffs: [] }),
    ];
    expect(renderCellBody()).not.toContain('class="tc-diff-stat"');
  });

  it("estimates from the live row's own arguments before any result exists", () => {
    const html = liveToolRow({
      kind: "tool",
      toolCallId: "t1",
      name: "edit",
      argumentsJson: JSON.stringify({ path: "src/b.rs", old_text: "a\nb\nc", new_text: "x" }),
      done: true,
      success: true,
    }, "s1");
    expect(html).toContain('class="tc-diff-add" title="+1 lines added"');
    expect(html).toContain('class="tc-diff-rem" title="-3 lines removed"');
  });

  it("renders no chip for tools that do not change files", () => {
    state.history = [
      assistantWithCall("c1", "grep", { pattern: "x", path: "src" }),
      toolResult("c1", "grep", "matches"),
    ];
    expect(renderCellBody()).not.toContain('class="tc-diff-stat"');
  });
});

describe("failure affordance", () => {
  it("keeps a failed row collapsed — the error rides the affordance, not a force-open", () => {
    state.history = [
      assistantWithCall("c1", "write", { path: "src/new.rs", content: "hello\n" }),
      toolResult("c1", "write", "denied", null, "The operator denied the write to src/new.rs."),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call");
    expect(cell.hasAttribute("open")).toBe(false);
    const word = cell.querySelector(".tc-fail-word");
    expect(word).toBeTruthy();
    expect(word.getAttribute("title")).toContain("denied the write");
    const copyBtn = cell.querySelector(".tc-fail-copy");
    expect(copyBtn?.dataset.error).toContain("denied the write");
    expect(copyBtn?.dataset.action).toBe("copy-tool-error");
  });

  it("shows no affordance on a successful row", () => {
    state.history = [
      assistantWithCall("c1", "grep", { pattern: "x" }),
      toolResult("c1", "grep", "matches"),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call");
    expect(cell.querySelector(".tc-fail-word")).toBeNull();
    expect(cell.querySelector(".tc-fail-copy")).toBeNull();
  });

  it("keeps consult-with-output rows open (unchanged contract)", () => {
    state.history = [
      assistantWithCall("c1", "consult", { prompt: "escalate" }),
      toolResult("c1", "consult", "the big brain said: do X"),
    ];
    renderChat();
    expect(chat.querySelector(".tool-call").hasAttribute("open")).toBe(true);
  });

  it("opens failed rows again when verbose tool rows is on (live renderer)", () => {
    state.verboseToolRows = false;
    const failed = {
      kind: "tool",
      toolCallId: "t1",
      name: "process_exec",
      argumentsJson: JSON.stringify({ command: "make test" }),
      error: "make: *** [test] Error 1",
      done: true,
      success: false,
    };
    expect(liveToolRow(failed, "s1")).not.toMatch(/<details[^>]*open/);
    expect(liveToolRow(failed, "s1")).toContain('class="tc-fail-word"');
    expect(liveToolRow(failed, "s1")).toContain("make: *** [test] Error 1");
    state.verboseToolRows = true;
    expect(liveToolRow(failed, "s1")).toMatch(/<details[^>]*open/);
  });
});

describe("MCP hover legend", () => {
  it("decodes the wire name: server + hue slot on the identity mark's title", () => {
    const mark = toolIdentityMark("mcp__drill__ping");
    expect(mark).toContain("tc-id--mcp-");
    expect(mark).toContain('title="MCP server: drill (hue slot ');
    // Non-MCP rows keep the raw wire name as the hover title.
    expect(toolIdentityMark("process_exec")).toContain('title="process_exec"');
  });
});

// Summary-only lifecycle rows: a call whose result can
// never arrive must not offer a chevron. An approval-pending row has no body to
// expand onto, and an ORPHANED call — the run died between the call and its
// result (crash, gateway restart mid-dispatch) — has no output that would
// justify a settled-success play glyph. Both lifecycles render summary-only
// with the status explicit:
// canToggle=false, forceOpen suppressed, "stopped" named as
// an abnormal terminal. The states live in the shared row machinery here —
// a lifecycle, not a tool family.
describe("summary-only lifecycle rows (pending / stopped)", () => {
  it("renders an approval-pending call as a static row with the waiting note", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApprovals: [{ toolCallId: "c9" }],
    };
    state.history = [
      assistantWithCall("c9", "write", { path: "notes.md", content: "hi" }),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call--static");
    expect(cell).toBeTruthy();
    expect(cell.tagName).toBe("DIV");
    expect(chat.querySelector(".tool-call--static details")).toBeNull();
    expect(cell.innerHTML).toContain("waiting for approval");
    expect(cell.innerHTML).toContain("tc-pending");
    // No body and no diff estimate: neither can be true yet.
    expect(cell.innerHTML).not.toContain("no output recorded");
    expect(cell.innerHTML).not.toContain("tc-diff-stat");
  });

  it("renders an orphaned call (no result row) as stopped, not completed", () => {
    state.history = [
      assistantWithCall("c10", "write", { path: "notes.md", content: "hi" }),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call--static");
    expect(cell).toBeTruthy();
    expect(cell.tagName).toBe("DIV");
    expect(chat.querySelector(".tool-call--static details")).toBeNull();
    expect(cell.innerHTML).toContain("stopped");
    expect(cell.innerHTML).toContain("tc-stopped");
    // The old defect: the orphan rode the settled-success shape.
    expect(cell.innerHTML).not.toContain("tc-ok");
    expect(cell.innerHTML).not.toContain("no output recorded");
    expect(cell.innerHTML).not.toContain("tc-diff-stat");
  });

  it("keeps completed rows expandable details with their bodies", () => {
    state.history = [
      assistantWithCall("c11", "glob", { pattern: "src/**/*.js" }),
      toolResult("c11", "glob", "", null),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call");
    expect(cell.tagName).toBe("DETAILS");
    expect(cell.className).not.toContain("tool-call--static");
    expect(cell.innerHTML).toContain("no output recorded");
  });

  it("keeps pending winning when a pending call also has no result row", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApprovals: [{ toolCallId: "c12" }],
    };
    state.history = [
      assistantWithCall("c12", "process_exec", { command: "make test" }),
    ];
    renderChat();
    const cell = chat.querySelector(".tool-call--static");
    expect(cell).toBeTruthy();
    expect(cell.className).toContain("tool-call--pending");
    expect(cell.className).not.toContain("tool-call--stopped");
    expect(cell.innerHTML).toContain("waiting for approval");
    expect(cell.innerHTML).not.toContain(">stopped<");
  });
});

// Truncation notice: a persisted result carrying the gateway's
// bridge marker renders a styled notice — counts + a Load-full-output button
// — instead of unstyled marker prose, and the marker line leaves the body.
describe("truncation notice (spool hand-off)", () => {
  const spoolMarker = "\n... (output truncated: 800 of 699999 chars shown, 699199 omitted; full output saved to: .oxagent/spool/s1/tool-abc.txt) ...\n";

  it("renders the notice with counts + load button and strips the marker prose", () => {
    state.history = [
      assistantWithCall("c20", "process_exec", { command: "seq 1 700000" }),
      toolResult("c20", "process_exec", `head line${spoolMarker}tail line`, null),
    ];
    renderChat();
    const cell = [...chat.querySelectorAll(".tool-call")].find((c) => c.querySelector(".tc-spool-notice"));
    expect(cell).toBeTruthy();
    const notice = cell.querySelector(".tc-spool-notice");
    expect(notice.textContent).toContain("800 of 699,999 chars shown");
    expect(notice.textContent).toContain("699,199 omitted");
    const button = notice.querySelector("[data-action='load-spool-output']");
    expect(button).toBeTruthy();
    expect(button.dataset.path).toBe(".oxagent/spool/s1/tool-abc.txt");
    // The marker prose no longer rides the output wall.
    const body = cell.querySelector(".tc-output");
    expect(body.textContent).not.toContain("output truncated");
    expect(body.textContent).toContain("head line");
    expect(body.textContent).toContain("tail line");
  });

  it("renders a counts-only notice with no button when nothing was spooled", () => {
    const bare = "\n... (output truncated: 64000 of 90000 chars shown, 26000 omitted) ...\n";
    state.history = [
      assistantWithCall("c21", "read", { path: "big.txt" }),
      toolResult("c21", "read", `head${bare}tail`, null),
    ];
    renderChat();
    const notice = chat.querySelector(".tc-spool-notice");
    expect(notice).toBeTruthy();
    expect(notice.textContent).toContain("26,000 omitted");
    expect(notice.querySelector("[data-action='load-spool-output']")).toBeNull();
  });

  it("leaves untruncated output alone", () => {
    state.history = [
      assistantWithCall("c22", "process_exec", { command: "echo hi" }),
      toolResult("c22", "process_exec", "hi", null),
    ];
    renderChat();
    expect(chat.querySelector(".tc-spool-notice")).toBeNull();
    expect(chat.querySelector(".tc-output").textContent).not.toContain("chars shown");
  });
});

// Line-honest truncation: the client
// footer names the omitted LINES as well as chars, and a live row's evidence
// preview lifts the activity layer's counts-only marker out of the preview
// wall into a notice.
describe("line-honest truncation footers", () => {
  it("names the omitted lines in the client footer", () => {
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_lines",
      name: "process_exec",
      argumentsJson: JSON.stringify({ command: "seq 1 500" }),
      error: null,
      outputPreview: Array.from({ length: 500 }, (_, i) => `line ${i}`).join("\n"),
      success: null,
      done: false,
    }, "s1");
    expect(row).toMatch(/\d{1,3} more chars, \d{1,3} more lines — see receipt/);
  });

  it("keeps the chars-only footer for a single-line remainder", () => {
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_wide",
      name: "process_exec",
      argumentsJson: JSON.stringify({ command: "yes" }),
      error: null,
      outputPreview: "x".repeat(5000),
      success: null,
      done: false,
    }, "s1");
    expect(row).toContain("1,000 more chars — see receipt");
    expect(row).not.toContain("more lines");
  });

  it("lifts the activity marker out of a live preview into a counts notice", () => {
    const preview = "head lines\n... (output truncated: 3600 chars omitted) ...\ntail lines";
    const row = liveToolRow({
      kind: "tool",
      toolCallId: "call_live_marker",
      name: "process_exec",
      argumentsJson: JSON.stringify({ command: "seq 1 5000" }),
      error: null,
      outputPreview: preview,
      success: null,
      done: false,
    }, "s1");
    expect(row).toContain("3,600 chars omitted");
    expect(row).toContain("full text when the run settles");
    // The marker prose no longer rides the preview wall.
    expect(row).not.toContain("output truncated:");
    expect(row).toContain("head lines");
    expect(row).toContain("tail lines");
  });
});
