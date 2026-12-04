// The Context floating window — the single context-usage surface, merging the
// two it replaces: the header-meter donut modal (a blocking <dialog>) and the
// composer-anchored popup. A non-modal "model window" (the same generic chrome
// as the Command Center — render/float-window.js) that can be dragged,
// resized, and PINNED so the live breakdown stays overlayed while the operator
// watches a run — the thing a blocking modal could never do.
//
// Same data as always: GET /sessions/:id/context (chars/4 estimate, no LLM
// call) + GET /sessions/:id/stats (cache accounting), grouped by the shared
// contextCategories math (render/context.js) so every meter, donut, and row
// agrees. Both payloads come from the session-scoped context store
// (state/context-usage.js) — the header meter and the composer ring read the
// same frame this window draws, so the badge and the donut cannot disagree
// while a compaction moves one of them. Refetched on every open, quietly every
// 5s while open, and by the store's own live-run poll when it is closed.
// Both triggers — the header context meter and the composer gauge icon —
// toggle this one window.

import { esc, formatTokens, state, openFloatWindow, closeFloatWindow, formatDecodeRate, decodeCoverageClause } from "../state.js";
import { requestRender } from "../state/render-scheduling.js";
import { contextReport, contextFrame, reconcileContextFrame, compactionState } from "../state/context-usage.js";
import { contextCategories, donutStops, cacheHitLine, windowUsageView, contextPressureClass, contextRingHtml, compactsClauseText, compactionFloorTokens as postCompactionFloor } from "./context.js";
import { detailsOpenAttr } from "./_internal.js";
import { floatWindowChrome } from "./float-window.js";
import { getSessionStats } from "../api.js";

// Module-local data state — the open/pin/geometry lifecycle lives in the
// generic registry (state.floatWindows.context); this holds only the stats
// payload and the load state. The context report is NOT held here: the store
// owns it, so the window and the meter never read two copies fetched on two
// cadences.
const data = { loading: false, error: null, stats: null };

const REFRESH_MS = 5000;
let refreshTimer = null;

// Silent refresh: no loading flag (the current data stays visible), discard
// the result if the window closed mid-fetch, and keep the last good data on
// error — a stale-looking number beats an error flash during a run. Reads the
// selected session live so switching threads mid-open repoints the interval
// (the popup's closure captured the opening session forever).
async function refreshContextData() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  try {
    // The store's read is single-flight per session, so this shares the same
    // GET /context the live-run poll is already making instead of racing it.
    const [report, stats] = await Promise.all([
      reconcileContextFrame(sessionId),
      getSessionStats(sessionId),
    ]);
    if (!state.floatWindows.context.open) return;
    data.stats = stats;
    data.error = null;
    requestRender();
  } catch (err) {
    if (state.floatWindows.context.open && !contextReport(sessionId)) data.error = String(err?.message ?? err);
  }
}

export function startContextWindowRefresh() {
  stopContextWindowRefresh();
  refreshTimer = setInterval(refreshContextData, REFRESH_MS);
}

export function stopContextWindowRefresh() {
  if (refreshTimer) {
    clearInterval(refreshTimer);
    refreshTimer = null;
  }
}

/// Fetch fresh data for `sessionId` and paint it — the open path and the
/// Retry button both land here. `quiet` keeps the current content visible
/// while the fetch runs (the retry after an error shows the spinner).
export async function refreshContextWindow(sessionId, { quiet = false } = {}) {
  if (!sessionId) return;
  if (!quiet) {
    data.loading = true;
    data.error = null;
    requestRender();
  }
  try {
    const [, stats] = await Promise.all([
      reconcileContextFrame(sessionId),
      getSessionStats(sessionId),
    ]);
    data.stats = stats;
    data.error = null;
  } catch (err) {
    data.error = String(err?.message ?? err);
  }
  data.loading = false;
  requestRender();
}

/// Open the window (fetch fresh + start the quiet refresh interval).
export async function openContextWindow(sessionId) {
  openFloatWindow("context");
  await refreshContextWindow(sessionId);
  startContextWindowRefresh();
}

/// Close the window + stop the refresh interval. (The generic close paths —
/// pin/close buttons, outside click, Escape — run this via
/// actions/float-windows.js's close hook.)
export function closeContextWindow() {
  closeFloatWindow("context");
  stopContextWindowRefresh();
  // Release the last fetched stats/stats-error payload alongside the window —
  // the frame that drives the header/composer meter is session-scoped and
  // survives, but `data` exists to paint this one window; leaving it pinned
  // to a closed surface held a stale whole-section payload for the rest of
  // the session.
  data.loading = false;
  data.error = null;
  data.stats = null;
}

/// Toggle the window — the header context meter and the composer gauge icon
/// both route here.
export async function toggleContextWindow(sessionId) {
  if (state.floatWindows.context.open) closeContextWindow();
  else await openContextWindow(sessionId);
}

/// The composer-footer icon that toggles the window: the same live context
/// ring the chat header renders (16px, no label — the header carries the
/// number; the composer ring is the thumb-position reminder that the surface
/// exists). Click behavior is unchanged. Session-scoped like the header
/// meter: a background run's pressure must not paint onto this thread's
/// composer.
export function contextWindowIcon() {
  const cp = contextFrame(state.selectedSessionId);
  let pct = 0;
  let stateClass = "";
  // Measured vs unknown (C4): a fresh thread has no context reading yet — the
  // label must not announce a percentage that was never measured (the window
  // Body's honesty, for the pill). The ring's visual 0 stays:
  // nothing drawn is honest.
  let usageLabel;
  if (cp && (cp.budget || cp.window)) {
    const usageView = windowUsageView(cp.tokens ?? 0, { window: cp.window ?? 0, budget: cp.budget ?? 0 });
    pct = usageView.denominator > 0 ? usageView.pct : 0;
    stateClass = contextPressureClass(cp.pressure);
    usageLabel = `Context usage ${pct}% of window`;
  } else {
    usageLabel = "Context usage unknown yet";
  }
  return `<button type="button" class="context-window-icon ${stateClass}" data-action="toggle-context-popup" aria-label="${usageLabel} — click for the breakdown window" title="${usageLabel} · click for breakdown">${contextRingHtml(pct, { small: true })}</button>`;
}

/// The floating window: generic chrome around the merged breakdown body.
/// Exported for renderFloatWindows (main.js).
export function contextFloatWindow() {
  return floatWindowChrome({
    id: "context",
    title: "Context",
    titleIcon: "gauge",
    body: () => contextWindowBody(),
  });
}

/// The merged breakdown body: the donut modal's ring + pressure/cache summary
/// alongside the popup's category rows, session usage, and by-model
/// disclosure. Exported for direct unit testing.
export function contextWindowBody() {
  const sessionId = state.selectedSessionId;
  const report = contextReport(sessionId);
  const frame = contextFrame(sessionId);
  if (data.loading && !report) {
    return `<p class="ctxw-state"><span class="spinner" aria-hidden="true"></span> Loading context breakdown…</p>`;
  }
  if (data.error && !report) {
    return `<div class="ctxw-state ctxw-error" role="alert"><strong>Couldn't load context</strong><span>${esc(data.error)}</span><button type="button" class="ghost" data-action="context-refresh">Retry</button></div>`;
  }
  const ctx = report || {};
  const total = ctx.total_estimated_tokens || 0;
  // The HEADLINE numbers come from the shared frame, not from this window's
  // own copy of the report: the header meter and the composer ring read the
  // same frame, so a badge sitting on a pre-compact reading next to a donut
  // that already dropped is not a reachable state. The report supplies the
  // category slices below, which are its own additive estimate.
  const budget = frame?.budget || ctx.budget_tokens || 0;
  const used = frame?.tokens ?? ctx.projected_total_tokens ?? total;
  const windowTokens = frame?.window || ctx.context_window_tokens || 0;
  // Headline against the model's FULL window — the budget is the compaction
  // trigger (window × threshold), not the limit, and quoting it as the
  // denominator made a 1M-window model read as 524k. The budget rides as the
  // secondary "compacts at" clause instead. Shared helper with the header
  // meter so the surfaces can't disagree.
  const usageView = windowUsageView(used, { window: windowTokens, budget });
  const denominator = usageView.denominator;
  const usedPct = usageView.pct;
  // A fresh session has no context: "0 /? (0%)" read as broken —
  // the used line matches the donut's calm "0 tokens" instead. And with no
  // known denominator the usage degrades token-only (C7) — never X / X.
  const usedLine = used > 0
    ? (denominator > 0
      ? `${formatTokens(used)} / ${formatTokens(denominator)} (${usedPct}%)`
      : `${formatTokens(used)} tokens (window unknown)`)
    : "0 tokens";
  // One basis everywhere: the provider-anchored projection and the raw
  // chars/4 estimate are different numbers (dense code tokenizes below 4
  // chars/token), so slices drawn on the raw basis under a hole quoting the
  // anchored one made the pie and the number disagree whenever they
  // diverged. Scale the slices onto the headline basis — donut, rows, and
  // pcts all sum to the same `used` the meter quotes.
  const source = frame?.source ?? ctx.estimated_tokens_source;
  const anchored = source === "provider_anchored" && used > 0 && total > 0;
  const basisScale = anchored ? used / total : 1;
  const scaledCats = contextCategories(ctx).map((cat) => ({
    ...cat,
    tokens: Math.round(cat.tokens * basisScale),
  }));
  const cats = scaledCats
    .filter((cat) => cat.tokens > 0)
    .sort((a, b) => b.tokens - a.tokens);
  const stops = donutStops(scaledCats, anchored ? used : total);
  const donutStyle = stops
    ? `background: conic-gradient(${stops})`
    : "background: var(--border)";
  // The compaction clause names the trigger point (window × compression
  // threshold) that the headline doesn't quote — the shared wording (C5).
  const compactsClause = compactsClauseText(usageView, budget)
    ? ` · ${compactsClauseText(usageView, budget)}`
    : "";
  // When the anchored projection and the raw estimate diverge past the
  // meter's own threshold, name the estimate here: the donut's slices draw
  // the raw basis while the hole, bar, and this line quote the anchored
  // one (C2) — the pair belongs on the face, not just the footnote.
  const DIVERGENCE_RATIO = 1.15;
  const rawEstimateClause = source === "provider_anchored" && used > 0 && total > 0
    && (used > total * DIVERGENCE_RATIO || used < total / DIVERGENCE_RATIO)
    ? ` · raw estimate ${formatTokens(total)}`
    : "";
  const pressure = denominator > 0
    ? `<div class="ctxw-pressure">${usedPct}% of ${usageView.windowKnown ? "window" : "budget"}${compactsClause}${rawEstimateClause}</div>`
    : "";
  const cache = cacheHitLine(data.stats);
  const usage = [usageText(data.stats), decodeThroughputText(data.stats), toolSuccessText(data.stats)].filter(Boolean).join(" · ");
  const modelEntries = modelUsageEntries(data.stats);
  const models = modelEntries.map(({ model, runs, tokens, prompt, completion, cached, miss, write, breakdownCalls }) => {
    // Per-model economics ride the row when the gateway reported a
    // breakdown: two models with neck-and-neck totals are not the same bill
    // when one ran at a 91% cache hit (the §18 observation). Older gateways
    // without the fields render runs + tokens only.
    const hasSplit = prompt > 0 || completion > 0;
    const split = hasSplit ? `<span> · in ${formatTokens(prompt)} / out ${formatTokens(completion)}</span>` : "";
    // Per-model cache economics on the session line's contract (C3): a
    // coverage-known row (breakdown_calls reported) renders the rate as
    // cached/prompt — the session rate's own definition, so the surfaces
    // agree — with the write cost the hit rate alone hides; a row whose
    // provider never reported a breakdown renders n/a, never a fabricated
    // rate. Legacy payloads without the coverage field keep the old
    // best-effort line.
    const cache = breakdownCalls != null
      ? (breakdownCalls > 0 && prompt > 0
        ? `<span class="ctxw-model-cache"> · cache ${Math.min(100, Math.round((cached / prompt) * 100))}% (${formatTokens(cached)} read · ${formatTokens(write)} write · ${formatTokens(miss)} miss)</span>`
        : `<span class="ctxw-model-cache"> · cache n/a (no breakdown reported)</span>`)
      : (cached > 0 || miss > 0
        ? `<span class="ctxw-model-cache"> · cache ${Math.round((cached / (cached + miss)) * 100)}% (${formatTokens(miss)} miss)</span>`
        : "");
    // Stacked row (C1): the id owns its line and wraps — it can never be
    // ellipsized to nothing — and the counts own theirs, so no window width
    // can squeeze them. The full id still rides the title for hover.
    return `<div class="ctxw-model"><div class="ctxw-model-head"><span class="ctxw-model-name" title="${esc(model)}">${esc(model)}</span><span class="ctxw-model-tokens">${formatTokens(tokens)} tokens</span></div><div class="ctxw-model-meta"><span>${runs} run${runs === 1 ? "" : "s"}</span>${split}${cache}</div></div>`;
  }).join("");
  // The compaction's own truth, from the one session-scoped store
  // (state/context-usage.js): a compaction in flight reads here whichever
  // surface fired it — this button, the board's row, the thread menu — so no
  // surface can offer a second one while the first is running. The gateway
  // refuses the duplicate regardless (one compaction per session at a time).
  //
  // Mid-run is deliberately allowed: the pin lands for the thread's NEXT turn
  // and the live turn keeps its already-built context, so freeing room never
  // waits out a run.
  const compaction = compactionState(sessionId);
  // The compaction floor (C10): a labeled lower bound above the Compact
  // affordance — the shared helper in context.js owns the math (static
  // surfaces + retained window + the current user turn; legacy reports
  // degrade to static-only).
  const retainedTokens = ctx.retained_window?.estimated_tokens || 0;
  const compactionFloorTokens = postCompactionFloor(ctx);
  const floorLine = compactionFloorTokens > 0 && (ctx.recent_history?.estimated_tokens || 0) > 0
    ? `<div class="ctxw-floor">After compaction: at least ~${formatTokens(compactionFloorTokens)} tokens remain (${retainedTokens > 0 ? "static surfaces + the retained window survive" : "static surfaces survive"})</div>`
    : "";
  // In-flight state: the click is acknowledged immediately and the control
  // stops accepting a second one. Two concurrent compactions of one history
  // would summarize it twice — the gateway refuses the second, so the button
  // must not offer it.
  const compactDisabled = compaction.in_flight ? ' disabled aria-busy="true"' : "";
  const compactButton = `
    <hr class="ctxw-divider">
    ${floorLine}
    <button type="button" class="ctxw-compact" data-action="compact-session"${compactDisabled}>${compaction.in_flight ? "Compacting…" : "Compact now"}</button>`;
  const sourceLine = source === "provider_anchored"
    ? "anchored on provider-reported usage"
    : "a heuristic estimate";
  return `
    <div class="ctxw-summary">
      <div class="ctx-donut ctx-donut--sm" style="${donutStyle}" role="img" aria-label="Context usage ${usedPct}%">
        <div class="ctx-donut-hole">
          <span class="ctx-donut-used">${formatTokens(used)}</span>
          <span class="ctx-donut-budget">${denominator > 0 ? `/ ${formatTokens(denominator)}` : "tokens"}</span>
        </div>
      </div>
      <div class="ctxw-summary-side">
        <div class="ctxw-used" aria-live="polite">${usedLine}</div>
        ${pressure}
        ${cache}
        ${usage ? `<div class="ctxw-usage">${usage}</div>` : ""}
      </div>
    </div>
    <div class="ctxw-bar"><span class="ctxw-bar-fill" style="width:${Math.min(100, usedPct)}%"></span></div>
    ${cats.length ? `<ul class="ctxw-rows">
      ${cats.map((cat) => `<li><span class="ctxw-dot" style="background:${cat.color}"></span><span class="ctxw-label">${esc(cat.label)}</span><span class="ctxw-tokens">${formatTokens(cat.tokens)}</span><span class="ctxw-pct">${Math.round(cat.pct * 100)}%</span></li>`).join("")}
      </ul>` : ""}
    ${modelEntries.length ? `<details class="ctxw-models"${detailsOpenAttr("ctxw:by-model")}><summary>By model · ${modelEntries.length}</summary>${models}</details>` : ""}
    ${briefSectionsHtml(ctx)}
    ${compactButton}
    <p class="ctxw-footnote">Token counts are a chars ÷ 4 surface estimate with structural overheads, ${sourceLine}. Refreshes every 5s while open.</p>`;
}

/// Per-section breakdown of the injected workspace brief (the `brief_sections`
/// rows on `ContextUsageReport`). The five categories above answer "which half
/// of the conversation is large"; this answers "which of the brief's dozen
/// sections" — the repo map, one instruction tier, the skills listing. A
/// `<details>` so it costs nothing until asked for, and remembered open like
/// the by-model list beside it. Stable and volatile sections are marked
/// because they cost the provider differently: a stable section rides the
/// cached prefix, a volatile one sits after history.
function briefSectionsHtml(report) {
  const sections = Array.isArray(report?.brief_sections) ? report.brief_sections : [];
  if (sections.length === 0) return "";
  const rows = sections
    .map((section) => {
      const tokens = typeof section.estimated_tokens === "number" ? section.estimated_tokens : 0;
      const hint = section.cache_hint === "volatile" ? "tail" : "cached";
      return `<li><span class="ctxw-label">${esc(section.name || "")}</span><span class="ctxw-tokens">${formatTokens(tokens)}</span><span class="ctxw-pct">${esc(hint)}</span></li>`;
    })
    .join("");
  return `<details class="ctxw-models"${detailsOpenAttr("ctxw:by-section")}><summary>By brief section · ${sections.length}</summary><ul class="ctxw-rows">${rows}</ul></details>`;
}

/// Cumulative usage line: the CLI's `sessions stats`
/// totals (runs/tokens/tools/consults) — the stats the window already fetches
/// for its cache line, surfaced instead of dropped.
function usageText(stats) {
  const s = stats?.stats ?? stats ?? {};
  if (!s.runs) return "";
  const bits = [
    `${s.runs} run${s.runs === 1 ? "" : "s"}`,
    `${formatTokens(s.total_tokens || 0)} tokens`,
  ];
  if (s.tool_calls) bits.push(`${s.tool_calls} tool call${s.tool_calls === 1 ? "" : "s"}`);
  if (s.consults) bits.push(`${s.consults} consult${s.consults === 1 ? "" : "s"}`);
  return bits.join(" · ");
}

/// Decode throughput for the session: the same reduction the CLI's
/// `sessions stats` and the `/stats` slash surface print (Σ completion tokens
/// over Σ measured decode window). Omitted entirely when no step measured a
/// window — a provider that answers whole turns has no rate, and "n/a" on
/// every such session is noise on a one-line summary. When only part of the
/// session measured, the coverage clause rides along so a rate covering 3 of
/// 40 steps never reads as the speed of the whole thread. Rounded whole, the
/// desktop's other rate surfaces' convention.
function decodeThroughputText(stats) {
  const s = stats?.stats ?? stats ?? {};
  const rate = Number(s.decode_tokens_per_second);
  if (s.decode_tokens_per_second == null || !Number.isFinite(rate)) return "";
  // The shared rate text and the shared coverage clause — the same words the
  // `/stats` read-out prints, so the same figure reads the same way here.
  const text = formatDecodeRate(rate);
  if (!text) return "";
  const measured = Number(s.decode_steps) || 0;
  const steps = Number(s.steps) || 0;
  return `${text}${decodeCoverageClause(measured, steps)}`;
}

/// Tool success rate (desktop-freeze F6): the session's structured
/// per-result error tally, so "is it actually succeeding" reads from data
/// instead of vibes. Rendered inside the usage line's stats family —
/// omitted entirely until the session has tool results (n/a ≠ 100%).
function toolSuccessText(stats) {
  const s = stats?.stats ?? stats ?? {};
  if (!s.tool_results) return "";
  const bps = s.tool_success_rate_bps;
  if (bps == null) return "";
  const pct = (Math.round(bps) / 100).toFixed(1).replace(/\.0$/, "");
  return `tools ${pct}% ok (${s.tool_errors} errored)`;
}

/// Per-model usage entries: the CLI's `sessions stats`
/// by-model breakdown (model → runs + tokens), collapsed under a "By model"
/// disclosure so the summary stays compact. Empty when the payload has no
/// By_model rows. The count feeds the disclosure's summary. Rows
/// sort tokens-desc (C1 cycle: C6 fold-in) so the biggest consumer is the
/// first row — the same order the category rows above use.
function modelUsageEntries(stats) {
  const s = stats?.stats ?? stats ?? {};
  const by = s.by_model;
  if (!by || typeof by !== "object") return [];
  return Object.entries(by)
    .filter(([, v]) => v && v.runs)
    .map(([model, v]) => ({
      model,
      runs: v.runs,
      tokens: v.tokens || 0,
      prompt: v.prompt_tokens || 0,
      completion: v.completion_tokens || 0,
      cached: Number(v.cached_input_tokens) || 0,
      miss: Number(v.cache_miss_tokens) || 0,
      // Presence-aware (C3): the coverage field's ABSENCE means a legacy
      // payload (best-effort line); a present 0 means the provider
      // reported no breakdown — n/a, never a fabricated rate.
      write: Number(v.cache_write_tokens) || 0,
      breakdownCalls: v.cache_breakdown_calls == null ? null : Number(v.cache_breakdown_calls) || 0,
    }))
    .sort((a, b) => b.tokens - a.tokens);
}
