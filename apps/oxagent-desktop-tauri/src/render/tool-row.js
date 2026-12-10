// The collapsible live tool-call row — shared by the chat streaming bubble and
// the swarm banner's child cards (streaming-order plan follow-up: child-card
// expansion "shares the row renderer"). Extracted from render/chat.js so the
// one-way chat → swarm import edge stays one-way: both surfaces import this
// module instead of either importing the other.
//
// A row is the chronological-fold shape: { kind, toolCallId, name, summary,
// argumentsJson, error, outputPreview, success, durationMs, startedAt, done }.
// Evidence fields are optional — rows fed by a producer without them (legacy
// gateway) still render their summary; the body simply stays empty.

import { esc, humanDuration, truncateText, state } from "../state.js";
import { icon, loadingSpinner } from "../lib/icons.js";
import { toolStyle } from "../lib/tool-style.js";
import { diffStat } from "../lib/diff-stat.js";
import { parseActivityTruncationMarker, stripActivityTruncationMarker } from "../lib/truncation-notice.js";
import { detailsOpenAttr } from "./_internal.js";
import { renderAnsiToHtml } from "../lib/ansi.js";

/// The "+N -N" line-count chip for a patch row's summary. Rendered
/// from a diff-stat ({added, removed} | null); zero sides drop out, and a
/// null/empty stat renders nothing. Sits after the target chip — the path,
/// then what happened to it.
export function diffStatChip(stat) {
  if (!stat) return "";
  const added = stat.added > 0
    ? `<span class="tc-diff-add" title="+${stat.added} lines added">+${stat.added}</span>`
    : "";
  const removed = stat.removed > 0
    ? `<span class="tc-diff-rem" title="-${stat.removed} lines removed">-${stat.removed}</span>`
    : "";
  if (!added && !removed) return "";
  return `<span class="tc-diff-stat">${added}${removed}</span>`;
}

/// Convenience for live rows: estimate straight off the row's parsed args.
export function liveDiffStatChip(name, args) {
  return diffStatChip(diffStat(name, args, null));
}

const FAIL_TITLE_CAP = 300;
const FAIL_ATTR_CAP = 2000;

/// The failed row's summary affordance: a dotted-underline status
/// word whose hover title carries the reason, plus an inline copy button —
/// The row stays collapsed; the
/// error no longer forces it open, and the body keeps the full text.
/// Empty for anything that is not a failure with error text.
export function failAffordanceHtml(errorText) {
  const text = String(errorText ?? "").trim();
  if (!text) return "";
  const title = text.length > FAIL_TITLE_CAP ? `${text.slice(0, FAIL_TITLE_CAP)}…` : text;
  const attr = text.length > FAIL_ATTR_CAP ? `${text.slice(0, FAIL_ATTR_CAP)}…` : text;
  return `<span class="tc-fail-word" title="${esc(title)}">error</span><button type="button" class="tc-fail-copy" data-action="copy-tool-error" data-error="${esc(attr)}" title="Copy error">${icon("copy")}</button>`;
}

/// The tools whose target is a file they WROTE. A click on one of those opens
/// its diff (Review, scoped to the path) — the change itself is what the
/// operator is asking for, and the diff is the only place it is legible.
const FILE_WRITE_TOOLS = new Set(["edit", "write", "patch", "apply_patch", "workspace_patch"]);

/// How a tool call's target path should open when the operator clicks it, or
/// null when the target is not a plain file (a command, a search pattern, an
/// id). Patch-family calls open their diff; a read opens the file itself.
/// `read` with a search or list operation is scoped to a directory or a
/// pattern, so it stays text. `view_image` opens the file too — the row says
/// "Viewed image '.oxagent/artifacts/….png'", and the image itself is one
/// click away in the panel (the Files tab's viewer).
export function targetPathAction(name, args) {
  const n = String(name || "").toLowerCase();
  const path = typeof args.path === "string" ? args.path : "";
  if (!path) return null;
  if (FILE_WRITE_TOOLS.has(n)) return { path, mode: "diff" };
  if (n === "read" || n === "view_image") {
    const op = String(args.operation || args.action || "").toLowerCase();
    if (op === "list" || op === "search") return null;
    return { path, mode: "file" };
  }
  return null;
}

/// The tool-call target: a button when the call is about a file (see
/// `targetPathAction`), plain text otherwise. A button rather than a styled
/// code span so the jump is reachable by keyboard and announced as an action.
/// Both forms carry the untruncated target in a title — the chip ellipsizes
/// past 60ch, and hover is the only way back to the full text.
/// The identity mark: the tool's own glyph in its family hue (the modifier
/// class carries the --tool-* token), leading the verb area so a row declares
/// WHAT ran before anything else. Status stays orthogonal — the
/// spinner/check/✗ glyph keeps its own colors. `title` answers hover: the
/// raw tool name for built-ins, the decoded server + hue slot for MCP rows
/// (the badge beside it repeats the raw wire name either way).
export function toolIdentityMark(name, args) {
  const style = toolStyle(name, args);
  // MCP rows decode the wire name on hover — which server answered and
  // which palette slot its hash picked — instead of repeating the raw name
  // The badge already carries. A skill row
  // answers the same question a skill's hue now raises: which skill loaded.
  const title = style.family === "mcp"
    ? `MCP server: ${style.server} (hue slot ${String(style.modifier || "").replace("mcp-", "")})`
    : style.skillName
      ? `Skill: ${style.skillName}`
      : String(name);
  return `<span class="tc-id tc-id--${style.modifier}" title="${esc(title)}">${icon(style.glyph)}</span>`;
}

/// The verb-area HTML for a row: the human verb, except MCP rows decode to
/// "MCP · server · tool" with the server dimmed — the
/// raw `mcp__server__tool` string stays in the badge/title, never the prose.
export function toolVerbHtml(name, verb) {
  const style = toolStyle(name);
  if (style.family !== "mcp") return esc(verb);
  return `MCP · <span class="tc-mcp-server">${esc(style.server)}</span> · ${esc(style.tool)}`;
}

export function targetChip(name, args, refinedTarget, callId = null) {
  const action = targetPathAction(name, args);
  // A skill's name is its title, so it wears that skill's hue — the same
  // color as the row's glyph, which is what makes two skill loads in one
  // transcript tellable apart at a glance. Only the plain-text branch can
  // reach this: `targetPathAction` needs a `path`, and a skill_load call
  // carries a `name` instead.
  const style = toolStyle(name, args);
  const skillTint = style.skillName ? ` tc-target--${style.modifier}` : "";
  if (!action) return `<code class="tc-target${skillTint}" title="${esc(refinedTarget)}">${esc(refinedTarget)}</code>`;
  const title = action.mode === "diff" ? `Show the change to ${refinedTarget}` : `Open ${refinedTarget}`;
  // A diff chip that names its call lets the Review tab answer from the call's
  // own persisted diff — a change that survives commits, staging, and later
  // edits, which the working tree alone cannot promise.
  const callAttr = action.mode === "diff" && callId != null
    ? ` data-call-id="${esc(String(callId))}"`
    : "";
  return `<button type="button" class="tc-target tc-path" data-action="open-workspace-path" data-mode="${action.mode}" data-path="${esc(action.path)}"${callAttr} title="${esc(title)}">${esc(refinedTarget)}</button>`;
}

/// Map a tool name to a short past-tense verb + the target string worth showing
/// in the summary line. Workspace read/search → "read"/"searched"; patch →
/// "edited"; process_exec → "ran command"; anything else keeps the raw name.
export function toolVerbAndTarget(name, target, args) {
  const n = name.toLowerCase();
  if (n === "process_exec" || n === "exec" || n === "shell") return { verb: "ran command", target };
  if (n === "consult") {
    // The Small Brain reached up to the Big Brain for guidance. Surface the
    // question preview as the target so the transcript reads
    // "consulted Big Brain — how should I structure the retry loop?".
    const q = String(args.question || "").trim();
    const preview = truncateText(q, 80);
    return { verb: "consulted Big Brain", target: preview };
  }
  if (n === "todo") {
    // The agent updated its progress list. Show the status breakdown so the
    // transcript line reads "updated progress — 2 done · 1 in progress · 3 pending"
    // rather than a bare count.
    const counts = todoCounts(Array.isArray(args.todos) ? args.todos : []);
    const parts = [
      counts.done ? `${counts.done} done` : "",
      counts.inProgress ? `${counts.inProgress} in progress` : "",
      counts.pending ? `${counts.pending} pending` : "",
    ].filter(Boolean);
    const target = parts.join(" · ");
    return { verb: "updated progress", target: target || "cleared" };
  }
  if (n === "swarm_spawn") return { verb: "delegated to Small Brains", target };
  if (n === "swarm_apply") return { verb: "applied child work", target };
  if (n === "benchmark_control") {
    const a = String(args.action || "").toLowerCase();
    if (a === "run") return { verb: "queued benchmark run", target: args.benchmark || args.template || target };
    if (a === "create") return { verb: "created benchmark", target: args.template || args.scaffold?.name || target };
    return { verb: "benchmark control", target: a || target };
  }
  if (n === "benchmark_inspect") return { verb: "inspected benchmarks", target: String(args.action || "") || target };
  if (n === "benchmark_query") return { verb: "queried benchmark data", target: args.group_by ? `${args.group_by} × ${args.metric || "report"}` : "full report" };
  if (n === "workspace_patch" || n === "apply_patch" || n === "edit" || n === "write" || n === "patch") {
    const op = args.operation || args.action || (args.content != null ? "wrote" : "edited");
    return { verb: String(op), target: target || (args.path || "") };
  }
  if (n === "grep") return { verb: "searched", target: args.query || target || "" };
  if (n === "glob") return { verb: "found files", target: args.pattern || target || "" };
  if (n === "read") {
    const op = args.operation || args.action;
    if (op === "search" || args.pattern) return { verb: "searched", target: args.pattern || target };
    if (op === "list" || args.path == null) return { verb: "listed", target: args.path || "" };
    return { verb: "read", target };
  }
  if (n === "view_image") return { verb: "viewed image", target };
  if (n === "skill_load") {
    // The skill IS the target. The generic resolver reads only
    // command/cmd/path/pattern/query/input, none of which a skill_load call
    // carries — so this case is what keeps a skill_load row from rendering
    // `skill_load` with an empty target and every skill looking identical.
    return { verb: "loaded skill", target: String(args.name ?? "").trim() || target };
  }
  return { verb: name, target };
}

/// Tally todos by status into {pending, inProgress, done}. Defensive against
/// missing/unknown status strings (collapses to "pending").
export function todoCounts(todos) {
  const counts = { pending: 0, inProgress: 0, done: 0 };
  for (const t of todos) {
    const s = String(t.status || "pending");
    if (s === "done") counts.done += 1;
    else if (s === "in_progress") counts.inProgress += 1;
    else counts.pending += 1;
  }
  return counts;
}

/// Cap a tool result at a few screenfuls so an expanded cell doesn't dominate
/// the transcript. The full output is recoverable from the flight receipt; this
/// is the inline preview.
export function truncateToolOutput(text, max = 4000) {
  const t = String(text || "").trimEnd();
  if (t.length <= max) return t;
  const head = t.slice(0, max);
  // Line-honest footer (TUI parity, parity #13): the char cut usually hides
  // whole lines too — name both costs, not just the chars.
  const remainder = t.slice(max);
  const moreLines = remainder.split("\n").length;
  const lines = moreLines > 1 ? `, ${moreLines.toLocaleString()} more lines` : "";
  return `${head}\n… (${(t.length - max).toLocaleString()} more chars${lines} — see receipt)`;
}

/// While a call is still running its row reads the in-progress form
/// ("running cargo check", "searching") — a past-tense verb beside a spinner
/// reads as already finished. Mapped from the past-tense verbs above so the
/// table stays the single source; verbs not mapped (edit/write operations)
/// describe intent either way and keep their form.
const PROGRESSIVE_VERBS = new Map([
  ["ran command", "running"],
  ["searched", "searching"],
  ["read", "reading"],
  ["listed", "listing"],
  ["found files", "finding files"],
  ["consulted Big Brain", "consulting Big Brain"],
  ["updated progress", "updating progress"],
  ["delegated to Small Brains", "delegating to Small Brains"],
  ["applied child work", "applying child work"],
]);

/// One expandable row for a live (or live-folded) tool call: glyph (spinner /
/// ✓ / ✗), verb + target, duration; the body carries the execution evidence —
/// error line, ANSI output preview, raw arguments. Failed rows open by default
/// (per-row intent tracked by detailsOpenAttr so operator toggles survive
/// re-renders). `sessionId` scopes the open/close intent key — callers pass
/// their own session (or child) identity so intents never collide across
/// surfaces. `innerOnly` (chat streaming fast path) drops the row's own
/// <details> wrapper: the patch root is the row element and patch() diffs
/// children-only, so a wrapper would be adopted as a child of the live row.
export function liveToolRow(row, sessionId, innerOnly = false) {
  const running = !row.done;
  const failed = row.done && row.success === false;
  let args = {};
  if (row.argumentsJson) {
    try {
      const parsed = JSON.parse(row.argumentsJson);
      if (parsed && typeof parsed === "object") args = parsed;
    } catch {
      // Non-JSON arguments: keep the raw string as the target-ish display.
      args = { input: row.argumentsJson };
    }
  }
  const target = String(args.command || args.cmd || args.path || args.pattern || args.query || args.input || "");
  const rawName = String(row.name || "tool");
  let { verb, target: refinedTarget } = toolVerbAndTarget(rawName, target, args);
  if (running) verb = PROGRESSIVE_VERBS.get(verb) || verb;
  // The human verb is the label tier; the raw tool name rides along as a
  // badge whenever the mapping hides it ("searched" → was that grep?), so an
  // operator debugging surface choice never has to expand the row to find
  // out which tool actually ran.
  const identity = toolStyle(rawName, args);
  // The badge carries the raw name whenever the label hides it — always for
  // MCP (whose prose decodes to "MCP · server · tool") and for any tool whose
  // human verb differs from its wire name.
  const badge = identity.family === "mcp" || verb.toLowerCase() !== rawName.toLowerCase()
    ? `<span class="tc-tool">${esc(rawName)}</span>`
    : "";
  const idMark = toolIdentityMark(rawName, args);
  const glyph = running
    ? `<span class="tc-glyph tc-run">${loadingSpinner()}</span>`
    : `<span class="tc-glyph ${failed ? "tc-fail" : "tc-ok"}">${failed ? icon("close") : icon("check")}</span>`;
  const duration = row.done && row.durationMs != null
    ? `<span class="tc-dur">${humanDuration((row.durationMs || 0) / 1000)}</span>`
    : "";
  // The verb is its own span. While the call runs, the whole label group
  // (identity, badge, verb, target, stat) travels as ONE unit — the
  // compositor-only band on .tc-run-unit — and every color underneath stays
  // flat: the identity hue and the stat ink are the row's identity, the band
  // is only the state.
  const verbText = `<span class="tc-verb-text">${toolVerbHtml(rawName, verb)}</span>`;
  // The live row's change estimate rides the call's own arguments; the
  // persisted row replaces it with the exact stat once the result lands.
  const statChip = liveDiffStatChip(rawName, args);
  // Failed rows carry their reason on the summary affordance instead of
  // Force-opening. It never rides the sweep unit — the band is
  // running-only, the affordance is failure-only.
  const failAffordance = failAffordanceHtml(failed ? row.error : "");
  const runUnit = (label) => (running ? `<span class="tc-run-unit">${label}</span>` : label);
  // A seeded live row (a mid-turn attach) carries the host's own summary and no
  // raw arguments — the seed never ships a call's arguments. With nothing to
  // derive a target from, the verb heuristic can only guess ("glob found
  // files"), so the host's sentence ("Listed 12 files") is the truthful label.
  const hostSummaryOnly = row.seeded === true && !row.argumentsJson && Boolean(row.summary);
  const summaryLabel = !hostSummaryOnly && (refinedTarget || row.summary)
    ? runUnit(`${idMark}${badge}${verbText}${refinedTarget ? ` ${targetChip(rawName, args, refinedTarget, row.toolCallId)}` : ""}${statChip}`) + failAffordance
    : runUnit(`${idMark}${badge}<span class="tc-verb-text">${esc(hostSummaryOnly ? row.summary : rawName || "running")}</span>${statChip}`) + failAffordance;
  const key = `tool:live:${sessionId}:${row.toolCallId}`;
  const errorBlock = row.error
    ? `<div class="tc-error-line">${esc(row.error)}</div>`
    : "";
  // The activity layer's evidence preview carries its own counts-only marker
  //: lift it out of the preview wall — live rows have no spool, so
  // the notice is counts-only and names where the full text lands.
  const activityMarker = parseActivityTruncationMarker(row.outputPreview || "");
  const previewSource = activityMarker
    ? stripActivityTruncationMarker(row.outputPreview)
    : row.outputPreview || "";
  const outputText = truncateToolOutput(previewSource);
  const liveNotice = activityMarker
    ? `<div class="tc-spool-notice"><span class="tc-spool-counts">${activityMarker.omitted.toLocaleString()} chars omitted — full text when the run settles</span></div>`
    : "";
  const ansiOutput = outputText ? renderAnsiToHtml(outputText) : null;
  const outputBlock = outputText
    ? `<div class="tc-output${ansiOutput ? " tc-ansi" : ""}">${ansiOutput ?? esc(outputText)}</div>`
    : "";
  // A silent command success (`node --check` prints nothing) otherwise reads
  // as an evidence-free cell — surface the structured exit code instead.
  const exitCode = row.exit_code;
  const exitLine = exitCode != null && !outputText
    ? `<div class="tc-output tc-empty">exited ${esc(String(exitCode))} — no output</div>`
    : "";
  const argsBlock = row.argumentsJson
    ? `<div class="tc-args">${esc(truncateToolOutput(row.argumentsJson, 2000))}</div>`
    : "";
  const body = errorBlock || outputBlock || exitLine || liveNotice || argsBlock
    ? `${errorBlock}${outputBlock}${exitLine}${liveNotice}${argsBlock}`
    : running
      ? ""
      : `<div class="tc-output tc-empty">no output recorded</div>`;
  const summary = `<summary>${glyph}<span class="tc-verb">${summaryLabel}</span>${duration}</summary>`;
  const inner = `${summary}${body}`;
  if (innerOnly) return inner;
  const cls = `tool-call tool-call--live${failed ? " tool-call--failed" : ""}`;
  // Verbose tool rows (Settings → Basic) moves the default-open; a user's
  // per-row toggle still wins through the detailsOpenAttr intent tracker.
  // Verbose keeps every row's body mounted; a failure no longer does — its
  // Reason rides the summary affordance instead.
  return `<details class="${cls}"${detailsOpenAttr(key, state.verboseToolRows)}>${inner}</details>`;
}
