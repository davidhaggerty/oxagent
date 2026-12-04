// Category groups for the persisted transcript — the "Explore · 2 files" and
// "Build · 3 edits +21 −0" rows: consecutive same-category tool calls fold
// under ONE labeled row (family glyph in its hue, count summary, summed diff
// stat, failure count), and the individual cells keep their own identity
// marks, verbs, targets, and bodies inside a left-rail indent. A scan or an
// edit run is a stretch of near-identical one-liners whose SHAPE ("2 files ·
// 1 search") says more than any single row does.
//
// These two are the only categories that group because they are the only
// homogeneous walls: a run of commands is heterogeneous (each row's exit
// evidence is the point), web/consult/swarm rows are few and significant,
// and every other tool is a discrete moment, not a bulk activity. A group
// never hides information — the summary carries the summed line stat and the
// error count, the children stay one click away.
//
// Pure module: category table, grouping pass, summary text — no DOM, no
// state. render/chat.js composes the markup so each child cell keeps riding
// the per-call memo it already had, and the bench cell transcript (same
// transcriptBlocksHtml path) reads exactly like chat.

import { diffStat } from "../lib/diff-stat.js";

const CATEGORIES = {
  explore: {
    label: "Explore",
    glyph: "search",
    modifier: "read",
    tools: ["read", "grep", "glob", "view_image", "listen_audio"],
  },
  build: {
    label: "Build",
    glyph: "diff",
    modifier: "patch",
    tools: ["edit", "write", "patch", "apply_patch", "workspace_patch"],
  },
};

const BY_TOOL = new Map(
  Object.entries(CATEGORIES).flatMap(([id, category]) =>
    category.tools.map((tool) => [tool.toLowerCase(), id]),
  ),
);

/// The category id a tool name belongs to, or null when it never groups.
/// MCP names decode through tool-style at the cell layer and stay standalone
/// here — a null category is the whole contract.
export function toolCategoryOf(name) {
  return BY_TOOL.get(String(name || "").toLowerCase()) ?? null;
}

export function toolGroupIdentity(category) {
  return CATEGORIES[category] ?? null;
}

function argsOf(block) {
  const a = block?.toolCall?.arguments;
  return a && typeof a === "object" ? a : {};
}

/// Which explore bucket one call lands in — the noun the summary counts.
/// `read` overloads into search/list by its operation, so a single wire tool
/// contributes to three different nouns. Return keys match EXPLORE_NOUNS
/// exactly.
function exploreBucket(block) {
  const name = String(block?.toolCall?.name || "").toLowerCase();
  const args = argsOf(block);
  if (name === "grep") return "searches";
  if (name === "view_image") return "images";
  if (name === "listen_audio") return "clips";
  if (name === "glob") return "lists";
  const op = String(args.operation || args.action || "").toLowerCase();
  if (op === "search" || args.pattern) return "searches";
  if (op === "list" || args.path == null) return "lists";
  return "files";
}

const EXPLORE_NOUNS = [
  ["files", "file", "files"],
  ["images", "image", "images"],
  ["clips", "clip", "clips"],
  ["searches", "search", "searches"],
  ["lists", "list", "lists"],
];

const plural = (n, noun, pluralForm) => `${n} ${n === 1 ? noun : pluralForm ?? `${noun}s`}`;

/// Only the CALLS count — a thinking step (`kind: "reasoning"`) rides a run as a
/// transparent member so a stretch of calls that each reasoned first still
/// folds, and never contributes to a bucket, a line stat, or a failure count.
function toolBlocksOf(calls) {
  return (Array.isArray(calls) ? calls : []).filter((block) => block?.toolCall);
}

/// The collapsed row's count summary — the group's shape at a glance, in the
/// "2 files · 1 search" register. Buckets name WHAT the work touched, not
/// which wire tool ran (the children carry that).
export function toolGroupSummary(category, calls) {
  const toolCalls = toolBlocksOf(calls);
  if (category === "build") return plural(toolCalls.length, "edit");
  const buckets = { files: 0, images: 0, clips: 0, searches: 0, lists: 0 };
  for (const block of toolCalls) buckets[exploreBucket(block)] += 1;
  const parts = [];
  for (const [key, singular, pluralForm] of EXPLORE_NOUNS) {
    if (buckets[key] > 0) parts.push(plural(buckets[key], singular, pluralForm));
  }
  return parts.join(" · ") || plural(toolCalls.length, "call", "calls");
}

/// The summed +N −R line stat for a build group — exact off each result's
/// unified file_diffs where present, the args estimate otherwise (the same
/// source a single row's chip reads). Null when nothing reports a count, so
/// the collapsed row stays honest about having nothing to add.
export function toolGroupDiffStat(category, calls) {
  if (category !== "build") return null;
  const total = { added: 0, removed: 0 };
  let any = false;
  for (const block of toolBlocksOf(calls)) {
    const diffs = block?.result?.tool_results?.[0]?.data?.file_diffs;
    const stat = diffStat(String(block?.toolCall?.name || ""), argsOf(block), diffs ?? null);
    if (!stat) continue;
    total.added += stat.added;
    total.removed += stat.removed;
    any = true;
  }
  return any && (total.added > 0 || total.removed > 0) ? total : null;
}

/// How many children came back with an error result. The group must not hide
/// a failure behind its label — the summary names the count so a collapsed
/// run is still auditable at a glance.
export function toolGroupFailureCount(calls) {
  return toolBlocksOf(calls).filter((block) =>
    block?.result?.tool_results?.some((r) => r.error),
  ).length;
}

/// Fold consecutive same-category tool blocks (2+) into group blocks; groups
/// of one category never absorb another (read, read, edit, edit → explore
/// group + build group). Any other block passes through untouched, and a
/// non-tool block (assistant text, divider, tick) ends a run — grouping is
/// back-to-back calls, exactly the stretch the operator otherwise scrolls
/// past, never a family reunion across a turn of prose.
export function groupToolBlocks(blocks) {
  const out = [];
  let run = [];
  let runCategory = null;
  const flush = () => {
    // A run is two or more CALLS: a thought that rode along neither makes a
    // group nor counts as a member of one.
    if (runCategory && toolBlocksOf(run).length >= 2) {
      out.push({
        kind: "tool-group",
        category: runCategory,
        calls: run,
        messageIndex: run[0].messageIndex,
      });
    } else {
      out.push(...run);
    }
    run = [];
    runCategory = null;
  };
  for (const block of blocks) {
    const category = block.kind === "tool" ? toolCategoryOf(block.toolCall?.name) : null;
    if (category && category === runCategory) {
      run.push(block);
      continue;
    }
    // A thinking step of the same turn does not end the run — the model reasons,
    // calls, reasons, calls. It renders above the cell it precedes, inside the
    // fold, so the trace stays with the work it produced.
    if (block.kind === "reasoning" && runCategory) {
      run.push(block);
      continue;
    }
    flush();
    if (category) {
      runCategory = category;
      run = [block];
    } else {
      out.push(block);
    }
  }
  flush();
  return out;
}
