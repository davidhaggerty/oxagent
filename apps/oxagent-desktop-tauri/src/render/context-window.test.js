// Tests for the Context floating window (render/context-window.js) — the
// single context-usage surface that merged the header-meter donut modal and
// the composer-anchored popup. The window reuses the shared grouping math
// (contextCategories) — the surface to assert is the merged layout: donut +
// summary side, usage bar, descending category rows, cache-hit line, session
// usage, by-model disclosure; plus the open/toggle lifecycle (both triggers)
// and the refresh interval start/stop. Pure HTML-string asserts over the
// module data state via the harness DOM parser, with the gateway mocked.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

vi.mock("../api.js", () => ({
  getContext: vi.fn(),
  getSessionStats: vi.fn(),
}));

import { state, parse, invokeMock } from "../test/_harness.js";
import {
  contextWindowIcon,
  contextWindowBody,
  contextFloatWindow,
  toggleContextWindow,
  openContextWindow,
  refreshContextWindow,
  closeContextWindow,
  stopContextWindowRefresh,
} from "./context-window.js";
import { patch } from "./_internal.js";
import { getContext, getSessionStats } from "../api.js";
import { applyContextPressure, resetContextStoreForTest, noteCompactionStarted, noteCompactionSettled } from "../state/context-usage.js";
import { clicks } from "../actions/sessions.js";

function sampleReport(overrides = {}) {
  const section = (tokens) => ({ serialized_chars: tokens * 4, estimated_tokens: tokens, message_count: 1 });
  return {
    total_estimated_tokens: 990,
    system_prompt: section(200),
    custom_system_prompt: section(100),
    recent_history: section(300),
    reasoning: section(80),
    current_user: section(40),
    tool_schemas: section(180),
    history_summary: section(50),
    session_brief: section(30),
    workspace_brief: section(20),
    workspace_state: section(70),
    brief_sections: [
      { name: "Instructions from AGENTS.md", serialized_chars: 400, estimated_tokens: 100, cache_hint: "stable" },
      { name: "Repository map", serialized_chars: 280, estimated_tokens: 70, cache_hint: "volatile" },
    ],
    ...overrides,
  };
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.floatWindows.context = { open: false, pinned: false, x: null, y: null, w: 340, h: 440, z: 0 };
  getContext.mockReset();
  getSessionStats.mockReset();
  stopContextWindowRefresh();
  // The store is module state shared with the header meter and the composer
  // ring — every test starts from no reading at all.
  resetContextStoreForTest();
});

afterEach(() => {
  stopContextWindowRefresh();
  state.floatWindows.context.open = false;
});

describe("composer icon", () => {
  it("renders the live context ring with the toggle action and an aria-label", () => {
    // The session-scoped frame the header meter reads — the same object, so
    // the two rings are the same number by construction.
    applyContextPressure("s1", { pressure: 0.25, tokens: 8000, budget: 16000, window: 1_000_000 });
    const html = contextWindowIcon();
    expect(html).toContain('data-action="toggle-context-popup"');
    // The usage rides the button's accessible name; the ring is aria-hidden.
    expect(html).toContain('aria-label="Context usage 1% of window');
    expect(html).toContain("--ring-pct:1");
    expect(html).toContain('aria-hidden="true"');
  });

  it("says unknown instead of asserting 0% before any pressure exists (C4)", () => {
    // A fresh thread has no pressure data — the accessible name must not
    // announce a number that was never measured (the window body's
    // Honesty, for the pill).
    const html = contextWindowIcon();
    expect(html).toContain('aria-label="Context usage unknown yet');
    expect(html).not.toContain("Context usage 0%");
    expect(html).toContain('title="Context usage unknown yet · click for breakdown"');
  });

  it("keeps a measured 0% when pressure exists with zero tokens (C4)", () => {
    applyContextPressure("s1", { pressure: 0, tokens: 0, budget: 16_000, window: 32_000 });
    const html = contextWindowIcon();
    expect(html).toContain('aria-label="Context usage 0% of window');
  });

  it("recolors via the threshold classes on the same pressure the header uses", () => {
    applyContextPressure("s1", { pressure: 0.9, tokens: 450_000, budget: 500_000, window: 1_000_000 });
    expect(contextWindowIcon()).toContain("is-high");
    applyContextPressure("s1", { pressure: 1.2, tokens: 600_000, budget: 500_000, window: 1_000_000 });
    expect(contextWindowIcon()).toContain("is-over");
  });

  it("keeps a background thread's reading off this thread's composer", () => {
    applyContextPressure("other-thread", { pressure: 0.95, tokens: 500_000, budget: 500_000, window: 1_000_000 });
    const idle = contextWindowIcon();
    expect(idle).toContain("--ring-pct:0");
    expect(idle).not.toContain("is-high");
    expect(idle).not.toContain("is-over");
  });
});

describe("window render", () => {
  // The module's data state persists across tests in this file (it caches the
  // last payload so re-renders don't refetch), so the pristine-state cases —
  // loading + error — run before any test lands data.
  it("shows a loading state before the first fetch lands", async () => {
    getContext.mockReturnValue(new Promise(() => {}));
    getSessionStats.mockReturnValue(new Promise(() => {}));
    void openContextWindow("s1");
    expect(contextWindowBody()).toContain("Loading context breakdown");
  });

  it("renders an error state with an in-place Retry when the fetch fails", async () => {
    getContext.mockRejectedValue(new Error("gateway down"));
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    expect(node.textContent).toContain("Couldn't load context");
    expect(node.textContent).toContain("gateway down");
    expect(node.querySelector('[data-action="context-refresh"]')).not.toBeNull();
  });

  it("wraps the body in the generic float-window chrome", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    const node = parse(contextFloatWindow());
    const win = node.querySelector("#floatWindow-context");
    expect(win).not.toBeNull();
    expect(win.dataset.floatWindow).toBe("context");
    expect(node.querySelector(".float-window-title")?.textContent).toContain("Context");
    expect(node.querySelector('[data-action="float-window-close"][data-window="context"]')).not.toBeNull();
    // The merged body rides inside the chrome.
    expect(node.querySelector(".ctxw-summary")).not.toBeNull();
  });

  it("renders the merged shape once data lands", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { cache_hit_rate_bps: 9980, cached_input_tokens: 1200 } });
    await openContextWindow("s1");
    const html = contextWindowBody();
    // The donut ring (conic gradient over the shared stops) + used line.
    expect(html).toContain("conic-gradient(");
    // No window and no budget in the payload: the headline degrades to
    // token-only — never the usage quoted as its own denominator (C7).
    expect(html).toContain("990 tokens (window unknown)");
    expect(html).not.toContain("(100%)");
    expect(html).toContain("ctxw-bar-fill");
    // Five non-empty categories, sorted descending by tokens
    // (300 system > 260 conversation > 180 tools > 100 briefs > 80 reasoning).
    const rows = [...html.matchAll(/class="ctxw-label">([^<]+)<\/span><span class="ctxw-tokens">([^<]+)<\/span><span class="ctxw-pct">(\d+)%/g)];
    expect(rows.map((r) => r[1])).toEqual(["System Prompts", "Conversation", "Tools", "Briefs", "Reasoning"]);
    expect(rows.map((r) => r[2])).toEqual(["300", "260", "180", "170", "80"]);
    const pcts = rows.map((r) => Number(r[3]));
    expect([...pcts].sort((a, b) => b - a)).toEqual(pcts);
    // The row token counts sum to the header total — the slice math stays additive.
    const rowTokens = rows.reduce((sum, r) => sum + Number(r[2]), 0);
    expect(rowTokens).toBe(990);
    // The cache line mirrors the session cache accounting.
    expect(html).toContain("Cache hit 99.8%");
  });

  it("uses the live pressure budget as the denominator when a run reported one", async () => {
    // The report carries no window of its own, so the budget already known
    // to the store (a boundary frame from a live run) is the denominator —
    // and is named as such.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: {} });
    applyContextPressure("s1", { budget: 16000 });
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("990 / 16k (6%)");
    expect(contextWindowBody()).toContain("6% of budget");
  });

  it("heads with the report's window and demotes the budget to a compacts clause", async () => {
    // The report carries the resolved per-model window (1M for a known
    // model) and the budget derived from it (500k at threshold 0.5). The
    // headline quotes the window — quoting the budget made a 1M context
    // model read as 524k — and the budget rides as the secondary "compacts
    // at" clause. A live frame's smaller budget must not win over the fresh
    // report either.
    getContext.mockResolvedValue({ context: sampleReport({ context_window_tokens: 1_000_000, budget_tokens: 500_000 }) });
    getSessionStats.mockResolvedValue({ stats: {} });
    applyContextPressure("s1", { budget: 4000 });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("990 / 1M (0%)");
    expect(html).toContain("0% of window · compacts at 500k (50%)");
    expect(html).not.toContain("/ 4k");
  });

  it("omits the compacts clause when the budget equals the window", async () => {
    // Threshold 1.0 — "compacts at 100%" is noise.
    getContext.mockResolvedValue({ context: sampleReport({ context_window_tokens: 32_000, budget_tokens: 32_000 }) });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("990 / 32k (3%)");
    expect(html).toContain("% of window");
    expect(html).not.toContain("compacts at");
  });

  it("prefers the provider-anchored projected total in the hole and labels the source", async () => {
    getContext.mockResolvedValue({ context: sampleReport({ projected_total_tokens: 4_200, estimated_tokens_source: "provider_anchored" }) });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain(">4.2k<");
    expect(html).toContain("anchored on provider-reported usage");
    // ...and the heuristic label before the first provider report.
    getContext.mockResolvedValue({ context: sampleReport() });
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("a heuristic estimate");
  });

  it("renders a calm zero state for a fresh session", async () => {
    getContext.mockResolvedValue({ context: sampleReport({ total_estimated_tokens: 0 }) });
    getSessionStats.mockResolvedValue({ stats: {} });
    state.streaming = null;
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("0 tokens");
  });

  it("shows the session usage totals", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { runs: 12, total_tokens: 84000, tool_calls: 7 } });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("12 runs · 84k tokens · 7 tool calls");
  });

  it("includes the consult count when the session has reached up", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { runs: 3, total_tokens: 2000, consults: 2 } });
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("3 runs · 2k tokens · 2 consults");
  });

  it("shows the session decode throughput beside the totals", async () => {
    // 1200 completion tokens over 24s of measured decode → 50 tok/s, every
    // step measured so no coverage clause.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: { runs: 4, total_tokens: 9000, decode_tokens_per_second: 50, decode_steps: 6, steps: 6 },
    });
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("4 runs · 9k tokens · 50 tok/s");
  });

  it("discloses partial decode coverage on the same line", async () => {
    // Two of five steps measured: the rate describes the measured pair, and
    // the clause says so rather than letting it read as the whole thread.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: { runs: 5, total_tokens: 9000, decode_tokens_per_second: 47.6, decode_steps: 2, steps: 5 },
    });
    await openContextWindow("s1");
    expect(contextWindowBody()).toContain("48 tok/s (2 of 5 steps measured)");
  });

  it("omits the throughput bit when no step measured a window", async () => {
    // Whole-turn responses and pre-timing rows carry no window: absence,
    // never "0 tok/s" and never a bare "n/a" on every such session.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: { runs: 2, total_tokens: 500, decode_tokens_per_second: null, decode_steps: 0, steps: 3 },
    });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("2 runs · 500 tokens");
    expect(html).not.toContain("tok/s");
  });

  it("collapses the by-model breakdown under a disclosure with its count", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: {
        runs: 4,
        total_tokens: 9000,
        // Insertion order deliberately contradicts token order: the rows
        // render tokens-desc (C6), matching the category rows above.
        by_model: {
          "glm-4.7": { runs: 1, tokens: 2000 },
          "deepseek-v3": { runs: 3, tokens: 7000 },
        },
      },
    });
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    const details = node.querySelector("details.ctxw-models");
    expect(details).not.toBeNull();
    expect(details.querySelector("summary")?.textContent).toContain("By model · 2");
    const rows = [...details.querySelectorAll(".ctxw-model")];
    expect(rows.map((row) => row.querySelector(".ctxw-model-name")?.textContent)).toEqual(["deepseek-v3", "glm-4.7"]);
    expect(rows[0].querySelector(".ctxw-model-tokens")?.textContent).toBe("7k tokens");
    expect(rows[0].querySelector(".ctxw-model-meta")?.textContent).toContain("3 runs");
    // Legacy payloads without the per-model splits render no split noise.
    expect(details.textContent).not.toContain("in 0");
  });

  it("renders per-model cache economics in their own element beside the totals (§18, C1)", async () => {
    // The §18 observation: 3.35M vs 3.06M looked neck-and-neck while one ran
    // at a 91% cache hit — the split + cache line is the difference. Cache
    // economics ride their own element (C1), never fused into the runs line.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: {
        runs: 2,
        total_tokens: 6_410_000,
        by_model: {
          "mimo-4": {
            runs: 1,
            tokens: 3_060_000,
            prompt_tokens: 2_900_000,
            completion_tokens: 160_000,
            cached_input_tokens: 0,
            cache_miss_tokens: 0,
          },
          "deepseek-v4": {
            runs: 1,
            tokens: 3_350_000,
            prompt_tokens: 3_200_000,
            completion_tokens: 150_000,
            cached_input_tokens: 2_920_000,
            cache_miss_tokens: 280_000,
          },
        },
      },
    });
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    const details = node.querySelector("details.ctxw-models");
    // Tokens-desc despite mimo's payload-first insertion (C6 fold-in).
    const rows = [...details.querySelectorAll(".ctxw-model")];
    expect(rows.map((row) => row.querySelector(".ctxw-model-name")?.textContent)).toEqual(["deepseek-v4", "mimo-4"]);
    const deepseekRow = rows[0];
    const cache = deepseekRow.querySelector(".ctxw-model-cache");
    expect(cache?.textContent).toContain("cache 91%");
    expect(cache?.textContent).toContain("280k miss");
    expect(deepseekRow.querySelector(".ctxw-model-meta")?.textContent).toContain("in 3.2M / out 150k");
    // The no-breakdown model renders no fabricated cache element.
    expect(rows[1].querySelector(".ctxw-model-cache")).toBeNull();
  });

  it("keeps by-model rows overflow-honest at the window's 280px minimum (C1)", async () => {
    // The operator-reported garble: the id span was nowrap-ellipsized while
    // the stats span was flex: 0 0 auto inside one flex line — at narrow
    // window widths the row squeezed into soup. The stacked-row contract:
    // the id line wraps (never ellipsized to nothing) and no span is rigid.
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");
    const start = css.indexOf(".ctxw-model {");
    const end = css.indexOf(".ctxw-divider", start);
    const rules = css.slice(start, end);
    expect(rules).toContain("overflow-wrap");
    expect(rules).not.toContain("white-space: nowrap");
    expect(rules).not.toContain("text-overflow: ellipsis");
    expect(rules).not.toContain("flex: 0 0 auto");
  });

  it("names the raw estimate on the face when anchored and heuristic diverge (C2)", async () => {
    // The divergent pair on one face: the donut's slices draw the raw
    // heuristic total while the hole/bar/pressure line quote the anchored
    // projection — past the meter's own 1.15x threshold, the pressure line
    // names the raw estimate instead of leaving the pair to the footnote.
    getContext.mockResolvedValue({ context: sampleReport({ projected_total_tokens: 112, estimated_tokens_source: "provider_anchored", context_window_tokens: 32_000, budget_tokens: 16_000 }) });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("% of window");
    expect(html).toContain("raw estimate 990");
    // Near-agreement (within the 1.15x threshold) stays clean.
    getContext.mockResolvedValue({ context: sampleReport({ projected_total_tokens: 900, estimated_tokens_source: "provider_anchored", context_window_tokens: 32_000, budget_tokens: 16_000 }) });
    await openContextWindow("s1");
    expect(contextWindowBody()).not.toContain("raw estimate");
  });

  it("renders measured per-model cache economics with the write cost on the session line's contract (C3)", async () => {
    // Coverage-known row (breakdown_calls > 0): the rate is cached/prompt —
    // the session line's own definition, so the two surfaces agree — and
    // the write cost rides beside the read/miss split (the bill the hit
    // rate alone hides).
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: {
        runs: 1,
        total_tokens: 3_650_000,
        by_model: {
          "deepseek-v4": {
            runs: 1,
            tokens: 3_500_000,
            prompt_tokens: 3_500_000,
            completion_tokens: 150_000,
            cached_input_tokens: 2_920_000,
            cache_write_tokens: 300_000,
            cache_miss_tokens: 280_000,
            cache_breakdown_calls: 1,
          },
        },
      },
    });
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    const row = [...node.querySelectorAll(".ctxw-model")].find((r) => r.textContent.includes("deepseek-v4"));
    const cache = row.querySelector(".ctxw-model-cache");
    expect(cache?.textContent).toContain("cache 83%");
    expect(cache?.textContent).toContain("2.92M read");
    expect(cache?.textContent).toContain("300k write");
    expect(cache?.textContent).toContain("280k miss");
  });

  it("renders per-model cache n/a when no breakdown was reported, never a fabricated rate (C3)", async () => {
    // Coverage-absent row (breakdown_calls == 0, fields present — the
    // fixture's shape): "n/a", not a silent line and not a fabricated 0%.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: {
        runs: 1,
        total_tokens: 39,
        by_model: {
          "local-test": {
            runs: 1,
            tokens: 39,
            prompt_tokens: 12,
            completion_tokens: 27,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
          },
        },
      },
    });
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    const row = [...node.querySelectorAll(".ctxw-model")].find((r) => r.textContent.includes("local-test"));
    const cache = row.querySelector(".ctxw-model-cache");
    expect(cache?.textContent).toContain("cache n/a");
    expect(cache?.textContent).toContain("no breakdown reported");
  });

  it("renders a measured per-model 0% as an honest zero (C3)", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: {
        runs: 1,
        total_tokens: 550,
        by_model: {
          "local-test": {
            runs: 1,
            tokens: 550,
            prompt_tokens: 500,
            completion_tokens: 27,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 500,
            cache_breakdown_calls: 1,
          },
        },
      },
    });
    await openContextWindow("s1");
    const node = parse(contextWindowBody());
    const row = [...node.querySelectorAll(".ctxw-model")].find((r) => r.textContent.includes("local-test"));
    expect(row.querySelector(".ctxw-model-cache")?.textContent).toContain("cache 0% (0 read · 0 write · 500 miss)");
  });

  it("projects the post-compaction floor as a labeled lower bound (C10)", async () => {
    // The surfaces a compaction preserves — system, tools, briefs, and the
    // existing summary — are exactly computable from the report; what the
    // compacted history condenses to is not. The floor line says "at
    // least" and names its basis.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    const html = contextWindowBody();
    // Floor = 990 (total) − 300 (recent history) − 40 (current user) = 650.
    expect(html).toContain("at least ~650 tokens remain (static surfaces survive)");
  });

  it("omits the compaction floor when there is no history to free (C10)", async () => {
    getContext.mockResolvedValue({
      context: sampleReport({ total_estimated_tokens: 300, recent_history: { serialized_chars: 0, estimated_tokens: 0, message_count: 0 }, current_user: { serialized_chars: 0, estimated_tokens: 0, message_count: 0 } }),
    });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    expect(contextWindowBody()).not.toContain("after compaction");
  });

  it("keeps an opened by-model disclosure open across refresh re-renders (F-DP-1)", async () => {
    // The float re-patches every 5s while open. morphdom re-imposes the
    // template's closed state on any <details> the patch intent tracker
    // doesn't key — BY MODEL was the one disclosure in the app never given
    // detailsOpenAttr, so the operator's open collapsed on every refresh.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({
      stats: { runs: 4, total_tokens: 9000, by_model: { "deepseek-v3": { runs: 3, tokens: 7000 } } },
    });
    await openContextWindow("s1");
    // The keyed surface rides the template so the tracker can own the row.
    expect(contextWindowBody()).toContain('data-details-key="ctxw:by-model"');
    const root = document.createElement("div");
    patch(root, contextWindowBody());
    root.querySelector("details.ctxw-models").open = true;
    // The next refresh tick: the numbers moved (so the morph really runs,
    // not the identical-HTML fast path) and the template still says closed.
    getSessionStats.mockResolvedValue({
      stats: { runs: 5, total_tokens: 9500, by_model: { "deepseek-v3": { runs: 4, tokens: 7500 } } },
    });
    await refreshContextWindow("s1", { quiet: true });
    patch(root, contextWindowBody());
    expect(root.querySelector("details.ctxw-models").open).toBe(true);
  });
});

// The five categories say which half of the conversation is large; this says
  // which of the brief's dozen sections. Without it the operator can see that
  // Briefs costs 1.2k and has no way to learn the repo map is most of it.
  it("names each injected brief section with its tokens and cache class", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("By brief section");
    expect(html).toContain("Instructions from AGENTS.md");
    expect(html).toContain("Repository map");
    // Stable rides the cached prefix; volatile sits after history. The label
    // says which, because the two cost the provider differently.
    expect(html).toContain("cached");
    expect(html).toContain("tail");
  });

  it("omits the breakdown entirely when the report carries no sections", async () => {
    getContext.mockResolvedValue({ context: sampleReport({ brief_sections: [] }) });
    await openContextWindow("s1");
    expect(contextWindowBody()).not.toContain("By brief section");
  });

  describe("compact CTA (card 64)", () => {
  it("renders a Compact now button wired to the compact-session action", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { cache_hit_rate_bps: null } });
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain('data-action="compact-session"');
    expect(html).toContain("Compact now");
  });

  it("keeps the compact button live mid-run — the pin applies to the next turn", async () => {
    // Compacting mid-run never waits a run out: the live turn keeps its
    // already-built context and the pin lands for what comes next, so the
    // operator frees room without stopping work.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { cache_hit_rate_bps: null } });
    state.streaming = { sessionId: "s1", status: "streaming" };
    await openContextWindow("s1");
    const html = contextWindowBody();
    expect(html).toContain("Compact now");
    expect(parse(html).querySelector('[data-action="compact-session"]').disabled).toBe(false);
    state.streaming = null;
  });

  it("names the in-flight compaction and refuses a second click", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { cache_hit_rate_bps: null } });
    await openContextWindow("s1");
    // The in-flight claim comes from the one session-scoped store — the same
    // one the board's rows and the strip read, so the surfaces cannot disagree.
    noteCompactionStarted("s1");
    const html = contextWindowBody();
    // Two compactions of one history would summarize it twice for one click;
    // the click is acknowledged immediately rather than ignored.
    expect(html).toContain("Compacting…");
    expect(html).toContain('aria-busy="true"');
    expect(parse(html).querySelector('[data-action="compact-session"]').disabled).toBe(true);
    noteCompactionSettled("s1");
    expect(contextWindowBody()).toContain("Compact now");
  });

  it("stays open across a compaction so the drop is watchable", async () => {
    // The regression: the compact action closed this very window on its way
    // out, so the panel the operator clicked a button inside vanished — and
    // with it the only surface that showed the number dropping.
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: { cache_hit_rate_bps: null } });
    await openContextWindow("s1");
    expect(state.floatWindows.context.open).toBe(true);
    // The click POSTs the compact route and re-reads the totals; the window
    // stays open through both so the drop is watchable.
    invokeMock.mockImplementation((cmd, opts) =>
      Promise.resolve({
        status: 200,
        body: JSON.stringify(String(opts?.path ?? "").endsWith("/compact") ? { receipt: "Compacted" } : {}),
      }));
    await clicks["compact-session"]({ sessionId: "s1" });
    expect(state.floatWindows.context.open).toBe(true);
  });
});

describe("lifecycle", () => {
  it("toggles open then closed from either trigger path", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: {} });
    await toggleContextWindow("s1");
    expect(state.floatWindows.context.open).toBe(true);
    await toggleContextWindow("s1");
    expect(state.floatWindows.context.open).toBe(false);
  });

  it("closing stops the refresh interval", async () => {
    getContext.mockResolvedValue({ context: sampleReport() });
    getSessionStats.mockResolvedValue({ stats: {} });
    await openContextWindow("s1");
    expect(state.floatWindows.context.open).toBe(true);
    closeContextWindow();
    expect(state.floatWindows.context.open).toBe(false);
  });
});
