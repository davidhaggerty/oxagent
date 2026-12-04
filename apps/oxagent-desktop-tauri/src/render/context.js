// Context-usage shared math + parts. The user-facing surface is the Context
// floating window (render/context-window.js) — a draggable/resizable/pinnable
// overlay fed by this module's grouping, donut-stop, and cache-line helpers,
// so every meter, donut, and row agrees. Pure HTML/CSS — a conic-gradient
// donut, no SVG or canvas, matching the house style (the analytics sparkline
// is also CSS flex).
//
// The data comes from GET /api/v1/sessions/:id/context (a chars/4 estimate over
// the assembled prompt, no LLM call), fetched on demand by the window's open +
// refresh paths. The 9 backend sections are grouped into 5 user-facing
// categories:
//   System Prompts  ← system_prompt + custom_system_prompt
//   Conversation    ← recent_history (minus reasoning) + current_user
//   Reasoning       ← reasoning (sub-component of recent_history, broken out)
//   Tools           ← tool_schemas
//   Briefs          ← history_summary + session_brief + workspace_brief
//                     + workspace_state
// The two workspace halves stay separate backend sections so the breakdown view
// can name which one grew: `workspace_brief` is the stable instruction tiers,
// `workspace_state` the volatile post-history tail (repo map, git line,
// triggered skills, the project-memory salience index). They are both injected
// workspace context, so the donut shares one "Briefs" slice.
// Reasoning is subtracted from recent_history so the slices stay additive and
// sum to total_estimated_tokens (the single source of truth).

import { formatTokens } from "../state.js";

/// The 5 user-facing categories, in legend order. Each carries a key, label,
/// and CSS color token. `tokens` is computed from the report in
/// `contextCategories()` below; this table is just the presentation order + the
/// color mapping so the donut and the legend share one palette.
const CATEGORY_DEFS = [
  { key: "system", label: "System Prompts", color: "var(--cat-system)" },
  { key: "conversation", label: "Conversation", color: "var(--cat-conversation)" },
  { key: "reasoning", label: "Reasoning", color: "var(--cat-reasoning)" },
  { key: "tools", label: "Tools", color: "var(--cat-tools)" },
  { key: "briefs", label: "Briefs", color: "var(--cat-briefs)" },
];

/// Group the backend `ContextUsageReport` sections into the user-facing
/// categories and return them with token counts. Reasoning is subtracted from
/// recent_history so the 5 slices sum to `total_estimated_tokens`. Each entry:
/// { key, label, color, tokens, pct } where pct is the share of the total
/// (0..1). Exported for unit testing (the grouping math is the part worth
/// asserting — additive slices that sum to the total).
export function contextCategories(report) {
  if (!report) return [];
  const total = report.total_estimated_tokens || 0;
  const sectionTokens = (s) => (s && typeof s.estimated_tokens === "number" ? s.estimated_tokens : 0);
  // Reasoning is a sub-component of recent_history; pull it out so the
  // conversation slice reflects only the visible message text.
  const reasoning = sectionTokens(report.reasoning);
  const conversation = Math.max(0, sectionTokens(report.recent_history) - reasoning) + sectionTokens(report.current_user);
  const byKey = {
    system: sectionTokens(report.system_prompt) + sectionTokens(report.custom_system_prompt),
    conversation,
    reasoning,
    tools: sectionTokens(report.tool_schemas),
    briefs: sectionTokens(report.history_summary) + sectionTokens(report.session_brief) + sectionTokens(report.workspace_brief) + sectionTokens(report.workspace_state),
  };
  return CATEGORY_DEFS.map((def) => {
    const tokens = byKey[def.key] || 0;
    return { ...def, tokens, pct: total > 0 ? tokens / total : 0 };
  });
}

/// Build the conic-gradient stops for the donut. Each slice is "color start%
/// end%"; empty slices are skipped so the donut doesn't render zero-width
/// segments. Falls back to a neutral track when the total is zero.
///
/// `total` is the report's `total_estimated_tokens` — the SAME denominator the
/// legend pct and the hole use. Scaling the ring against the slice sum instead
/// would silently fill the ring to 100% even when the clamped slices sum below
/// the quoted total (the reasoning > recent_history edge case), making the ring
/// and the hole disagree on every open. Exported for the Context window.
export function donutStops(cats, total) {
  if (total <= 0) return null;
  let acc = 0;
  const stops = [];
  for (const cat of cats) {
    if (cat.tokens <= 0) continue;
    const start = (acc / total) * 100;
    acc += cat.tokens;
    const end = (acc / total) * 100;
    stops.push(`${cat.color} ${start.toFixed(2)}% ${end.toFixed(2)}%`);
  }
  return stops.join(", ");
}

/// The threshold state class for a live compaction pressure: `is-high` at
/// ≥0.8, `is-over` at ≥1.0, "" otherwise. One source for both ring mounts —
/// the header meter and the composer icon — so the amber/red points can
/// never drift between them. The thresholds key on the COMPACTION pressure,
/// not the window share (a 45%-of-window fill at the default 50% budget is
/// still nearly out of runway).
export function contextPressureClass(pressure) {
  const p = pressure ?? 0;
  return p >= 1.0 ? "is-over" : p >= 0.8 ? "is-high" : "";
}

/// The live context ring: a single-value conic-gradient fill from 12
/// o'clock over a dim track (the window donut's sweep, minus the category
/// slices — the breakdown stays in the Context window). Shared by the
/// header meter (22px) and the composer icon (16px); the fill color comes
/// from the state classes the mounts carry (`is-high`/`is-over`). The ring
/// itself is aria-hidden — the labeling control (the wrapping button)
/// carries the usage in its accessible name.
export function contextRingHtml(pct, { small = false } = {}) {
  const clamped = Math.max(0, Math.min(100, Number(pct) || 0));
  return `<span class="context-ring${small ? " context-ring--sm" : ""}" style="--ring-pct:${clamped}" aria-hidden="true"></span>`;
}

/// The window-first usage view every people-facing context surface renders.
/// The headline denominator is the model's FULL context window — what "1M
/// context model" means to an operator — because the auto-compaction budget
/// (window × compression threshold, 50% by default) is an internal trigger
/// point, not the model's limit; quoting it as the denominator made every
/// meter read at half the real capacity. The budget is still surfaced, but as
/// the secondary "compacts at" fact.
///
/// `window` is the resolved per-model window (profile override → built-in
/// catalog → global default) from the context report or the pressure
/// activity; `budget` is the compaction budget. When no window is known the
/// budget is the best available denominator (the historical behavior).
/// Shared by the Context floating window and the header meter so the two —
/// and any future surface — can never disagree on the denominator again.
export function windowUsageView(tokens, { window = 0, budget = 0 } = {}) {
  const windowKnown = window > 0;
  const denominator = windowKnown ? window : budget;
  // Uncapped on purpose: a reading past the window is a real state (mid-run
  // growth, or an uncompacted session about to ship an over-window request),
  // and clamping it at 100 turned "1.38M / 1.05M" into a calm-looking
  // "(100%)". Surfaces clamp the VISUAL fill themselves; the number and the
  // percentage tell the truth.
  const pct = denominator > 0 ? Math.round((tokens / denominator) * 100) : 0;
  return {
    denominator,
    windowKnown,
    pct,
    overWindow: windowKnown && tokens > window,
    // Share of the window the compaction budget represents (0.5 at the
    // default 50% threshold); null when there is no window/budget pair.
    budgetShare: windowKnown && budget > 0 ? Math.min(1, budget / window) : null,
  };
}

/// The post-compaction floor (C10): what a compact cannot go below — the
/// static surfaces (everything that is not history or the user turn) plus
/// the retained window plus the current user turn survive verbatim; only
/// the summarized prefix is replaced, and the replacement summary only adds
/// (its size is unknown before the summarizer runs), so the sum is a lower
/// bound. Legacy reports without the `retained_window` slice degrade to the
/// static-only approximation. 0 on an empty report.
export function compactionFloorTokens(report) {
  if (!report) return 0;
  const sectionTokens = (s) => (s && typeof s.estimated_tokens === "number" ? s.estimated_tokens : 0);
  const total = report.total_estimated_tokens || 0;
  const user = sectionTokens(report.current_user);
  const retained = sectionTokens(report.retained_window);
  const staticTokens = Math.max(0, total - sectionTokens(report.recent_history) - user);
  return retained > 0 ? staticTokens + retained + user : staticTokens;
}

/// The compaction clause, one wording everywhere it appears (C5): the
/// trigger point (window × compression threshold) with its share of the
/// window. Empty when there is no window/budget pair (budgetShare null)
/// or the budget IS the window (threshold 1.0 — "compacts at 100%" is
/// noise). Callers prepend their own separator.
export function compactsClauseText(usageView, budget) {
  if (usageView.budgetShare == null || usageView.budgetShare >= 1) return "";
  return `compacts at ${formatTokens(budget)} (${Math.round(usageView.budgetShare * 100)}%)`;
}

/// Render the session cache-hit line, or "" when the stats payload has no
/// cache data at all (fresh session). `stats` is the raw GET /stats body
/// (`{ stats: SessionStats }`). Coverage (`cache_breakdown_calls`) keeps a
/// provider that reports no breakdown ("n/a") distinct from a measured 0%.
export function cacheHitLine(stats) {
  const s = stats?.stats ?? stats ?? {};
  const bps = s.cache_hit_rate_bps;
  const cached = s.cached_input_tokens ?? 0;
  const written = s.cache_write_tokens ?? 0;
  const missed = s.cache_miss_tokens ?? 0;
  const reported = s.cache_breakdown_calls ?? 0;
  if (typeof bps !== "number") {
    return cached > 0 || written > 0
      ? `<div class="ctx-cache">Cache: ${formatTokens(cached)} hit · ${formatTokens(written)} write · rate n/a</div>`
      : "";
  }
  const rate = (bps / 100).toFixed(1);
  return `<div class="ctx-cache" title="${formatTokens(cached)} cache-read + ${formatTokens(written)} cache-write + ${formatTokens(missed)} miss input tokens this session · ${reported} call(s) reported a breakdown">Cache hit ${rate}% · ${formatTokens(cached)}</div>`;
}

/// The cache-hit-rate value alone ("99.8%"), for the composer popup's
/// "Average cache hit rate" footer. "" when the stats payload has no rate —
/// the popup then omits the footer line.
export function cacheHitRateText(stats) {
  const s = stats?.stats ?? stats ?? {};
  const bps = s.cache_hit_rate_bps;
  if (typeof bps !== "number") return "";
  return `${(bps / 100).toFixed(1)}%`;
}
