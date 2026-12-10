// Tests for the run-cost usage line (`streamingUsageLine`): the retry count
// is surfaced when the provider reported attempts, the cache-hit segment only appears with a breakdown, and the
// hover title carries the full breakdown. Also covers the live reasoning
// throughput line (`reasoningThroughput`) for the collapsed think-row
// summary.

import { describe, it, expect } from "vitest";
import { state, chat } from "../test/_harness.js";
import { streamingUsageLine, reasoningThroughput, renderChat, contextMeter } from "./chat.js";
import { seedContextFrame, resetContextStoreForTest } from "../state/context-usage.js";

describe("streamingUsageLine", () => {
  it("shows tokens and a retry count when retries happened", () => {
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 2,
    });
    expect(line).toContain("1.5k tokens");
    expect(line).toContain("retried 2×");
    expect(line).not.toContain("cache");
  });

  it("shows the cache-hit segment only when a breakdown exists", () => {
    const line = streamingUsageLine({
      prompt: 2000,
      completion: 500,
      total: 2500,
      cached: 1500,
      writes: 500,
      reasoning: 120,
      retries: 0,
    });
    expect(line).toContain("cache 75%");
    expect(line).not.toContain("retried");
  });

  it("omits both optional segments when absent", () => {
    const line = streamingUsageLine({
      prompt: 500,
      completion: 100,
      total: 600,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
    });
    expect(line).toContain("600 tokens");
    expect(line).not.toContain("retried");
    expect(line).not.toContain("cache");
  });

  it("keeps the full breakdown in the hover title", () => {
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 80,
      retries: 1,
    });
    expect(line).toContain("prompt 1.2k");
    expect(line).toContain("reasoning 80");
    expect(line).toContain("retried 1×");
  });

  it("shows the blended tok/s when a decode window was measured", () => {
    // 300 completion tokens over 6s of decode window → 50 tok/s, always
    // visible (not hover-only).
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      decodeMs: 6_000,
      decodeTokens: 300,
      reasoningMs: 0,
      contentMs: 6_000,
      firstTokenMs: 340,
    });
    expect(line).toContain("50 tok/s");
  });

  it("rates the calls the window measured, not every call the run made", () => {
    // The mixed-cohort fixture: a streamed call (100 tokens over 1s of
    // decode) beside a whole-turn call that measured no window but still
    // reported 500 completion tokens.
    //
    // The rate is 100 tok/s — the 500 untimed tokens never join a speed they
    // were not measured against. Dividing the run's 600 tokens by the 1s
    // window would report 600 tok/s for a response nobody timed.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 600,
      total: 1800,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      decodeMs: 1_000,
      decodeTokens: 100,
    });
    expect(line).toContain("100 tok/s");
    expect(line).not.toContain("600 tok/s");
  });

  it("hides tok/s when no decode window was measured", () => {
    // Whole-turn responses and pre-v83 runs carry no windows — absence,
    // never a fabricated rate.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
    });
    expect(line).not.toContain("tok/s");
  });

  it("names the calls the rate covers when it covers only part of the run", () => {
    // A speed measured over three of forty calls is not the run's speed, and
    // a bare "50 tok/s" reads as though it were — so the rate names its
    // cohort: the calls that carried a decode window and a counted usage.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      calls: 40,
      decodeCalls: 3,
      decodeMs: 6_000,
      decodeTokens: 300,
    });
    expect(line).toContain("50 tok/s (3 of 40 calls measured)");
  });

  it("drops the coverage clause when the rate covers every call", () => {
    // The clause is noise when the rate covers the whole run — and it would
    // also be a lie if it named a cohort the rate did not measure.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      calls: 3,
      decodeCalls: 3,
      decodeMs: 6_000,
      decodeTokens: 300,
    });
    expect(line).toContain("50 tok/s");
    expect(line).not.toContain("calls measured");
  });

  it("carries the split-phase detail on hover", () => {
    // 120 reasoning tokens over 5s → 24 tok/s; 180 content tokens
    // (completion − reasoning) over 3s → 60 tok/s.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 120,
      retries: 0,
      decodeMs: 8_000,
      decodeTokens: 300,
      reasoningMs: 5_000,
      phaseReasoningTokens: 120,
      contentMs: 3_000,
      phaseContentTokens: 180,
      firstTokenMs: 340,
    });
    const title = decodeHtmlAttribute(line);
    expect(title).toContain("first token 340 ms");
    expect(title).toContain("reasoning 24 tok/s");
    expect(title).toContain("content 60 tok/s");
  });

  it("omits phase-split hover lines whose window is missing", () => {
    // A provider that reports reasoning tokens but no phase windows (or a
    // run whose later calls lacked windows) renders the blended line only —
    // no half-computed split.
    const line = streamingUsageLine({
      prompt: 1200,
      completion: 300,
      total: 1500,
      cached: 0,
      writes: 0,
      reasoning: 120,
      retries: 0,
      decodeMs: 6_000,
      decodeTokens: 300,
    });
    const title = decodeHtmlAttribute(line);
    expect(line).toContain("50 tok/s");
    expect(title).not.toContain("first token");
    // No phase windows → no rate in the hover at all; the only tok/s on the
    // line is the blended one in the visible bits.
    expect(title).not.toContain("tok/s");
  });
});

describe("streamingUsageLine avg provider latency", () => {
  it("shows the averaged latency beside tok/s and splits it on hover", () => {
    // Two fully-measured calls: (120 + 340) + (80 + 210) = 750 ms of
    // request → first token over 2 calls → 375 ms avg; connect 200 / 2,
    // first token 550 / 2.
    const line = streamingUsageLine({
      prompt: 3200,
      completion: 800,
      total: 4000,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      latencySumMs: 750,
      connectSumMs: 200,
      firstTokenSumMs: 550,
      latencyCalls: 2,
    });
    expect(line).toContain("avg latency 375 ms");
    const title = decodeHtmlAttribute(line);
    expect(title).toContain("avg latency 375 ms");
    expect(title).toContain("avg connect 100 ms");
    expect(title).toContain("avg first token 275 ms");
  });

  it("reads a wait past one second in seconds, not four digits of ms", () => {
    const oneCall = (latencySumMs) =>
      streamingUsageLine({ total: 10, prompt: 5, completion: 5, cached: 0, retries: 0, latencySumMs, connectSumMs: 0, firstTokenSumMs: latencySumMs, latencyCalls: 1 });
    expect(oneCall(2_400)).toContain("avg latency 2.4s");
    expect(oneCall(30_000)).toContain("avg latency 30s");
  });

  it("hides avg latency when no call measured both windows", () => {
    // Whole-turn responses, pre-v83 runs, and calls that measured only one
    // window join no cohort — absence, never a fabricated wait.
    const legacy = streamingUsageLine({ total: 600, prompt: 500, completion: 100, cached: 0, retries: 0 });
    expect(legacy).not.toContain("latency");
    const unmeasured = streamingUsageLine({
      total: 600, prompt: 500, completion: 100, cached: 0, retries: 0,
      latencySumMs: 0, connectSumMs: 0, firstTokenSumMs: 0, latencyCalls: 0,
    });
    expect(unmeasured).not.toContain("latency");
  });
});

/// Pull the title attribute back out of the rendered HTML so assertions read
/// the operator-facing text, not its escaped form.
function decodeHtmlAttribute(html) {
  const match = html.match(/title="([^"]*)"/);
  return match
    ? match[1].replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&#x27;", "'")
    : "";
}

describe("reasoningThroughput", () => {
  it("estimates tok/s from chars and wall time (chars/4)", () => {
    const stats = { chars: 400, startedAt: 0, lastDeltaAt: 10_000 };
    expect(reasoningThroughput(stats)).toBe("10 tok/s");
  });

  it("never reports zero for a live trace", () => {
    const stats = { chars: 4, startedAt: 0, lastDeltaAt: 50_000 };
    expect(reasoningThroughput(stats)).toBe("1 tok/s");
  });

  it("degrades to empty before the first delta", () => {
    expect(reasoningThroughput(null)).toBe("");
    expect(reasoningThroughput({ chars: 10 })).toBe("");
    expect(reasoningThroughput({ chars: 10, startedAt: 5, lastDeltaAt: 5 })).toBe("");
  });
});

describe("durable run-cost line on a persisted turn", () => {
  // The live line dies with its stream, so the gateway ships one line per run
  // keyed by each run's own answer row; the transcript renders it with
  // the SAME builder the live bubble uses.
  function rendered(history, runUsageByMessageId) {
    state.history = history;
    state.streaming = null;
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.lastRun = null;
    state.runUsageByMessageId = runUsageByMessageId;
    renderChat();
    return chat;
  }

  const answer = { id: 2, role: "assistant", content: "the answer", timestamp: "2026-01-01T00:00:05Z" };
  const ask = { id: 1, role: "user", content: "hi", timestamp: "2026-01-01T00:00:00Z" };
  // 300 completion tokens over a 6s measured window → 50 tok/s.
  const usage = {
    prompt: 1200, completion: 300, total: 1500, cached: 0, writes: 0, reasoning: 0,
    retries: 0, calls: 1, decodeMs: 6_000, decodeTokens: 300, reasoningMs: 0, contentMs: 6_000,
    phaseReasoningTokens: 0, phaseContentTokens: 300,
    firstTokenMs: 340, latencySumMs: 0, connectSumMs: 0, firstTokenSumMs: 0, latencyCalls: 0,
  };

  it("hangs a run's cost line under the answer row it landed in", () => {
    const dom = rendered([ask, answer], new Map([[2, usage]]));
    const line = dom.querySelector(".streaming-usage");
    expect(line).not.toBeNull();
    expect(line.textContent).toContain("1.5k tokens");
    expect(line.textContent).toContain("50 tok/s");
  });

  it("renders no line on a row no run landed in", () => {
    // A run that produced no answer text stamps no row: absence, never a line
    // hung on whichever turn happens to be nearby.
    const dom = rendered([ask, answer], new Map());
    expect(dom.querySelector(".streaming-usage")).toBeNull();
  });

  it("keeps another run's line off this row", () => {
    // Keyed by row id, so a line for a different turn cannot leak onto this
    // one when only one of the two runs recorded an answer.
    const dom = rendered([ask, answer], new Map([[7, usage]]));
    expect(dom.querySelector(".streaming-usage")).toBeNull();
  });

  it("re-renders when the thread's lines change", () => {
    // The block memo keys on the usage object's identity: a rebuilt map must
    // not keep serving the previous render's (absent) line.
    rendered([ask, answer], new Map());
    const dom = rendered([ask, answer], new Map([[2, usage]]));
    expect(dom.querySelector(".streaming-usage")).not.toBeNull();
  });

  it("names the rate's cohort on the persisted line, like the live one", () => {
    // The persisted line carries the same fields the live accumulator
    // produces (the gateway reduces the run's usage frames), so it names
    // the same cohort: a rate measured over one of three calls says so
    // rather than reading as the run's whole speed.
    const dom = rendered([ask, answer], new Map([[2, { ...usage, calls: 3, decodeCalls: 1 }]]));
    const line = dom.querySelector(".streaming-usage");
    expect(line.textContent).toContain("50 tok/s (1 of 3 calls measured)");
  });
});

describe("toolCallCell deliverables row", () => {
  function renderedCell(history) {
    state.history = history;
    state.streaming = null;
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.lastRun = null;
    renderChat();
    return chat.querySelector(".tool-call");
  }

  it("renders Produced: with the changed paths from the patch result data", () => {
    const cell = renderedCell([
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "call-1", name: "workspace_patch", arguments: {} }],
      },
      {
        role: "tool",
        tool_call_id: "call-1",
        tool_results: [
          {
            tool_name: "workspace_patch",
            output: "patch applied",
            data: { changed_files: ["src/auth.rs: 12 -> 34 bytes", "src/api.rs: 0 -> 98 bytes"] },
          },
        ],
      },
    ]);
    expect(cell).not.toBeNull();
    const deliverables = cell.querySelector(".tc-deliverables");
    expect(deliverables).not.toBeNull();
    expect(deliverables.textContent).toContain("Produced:");
    expect(deliverables.textContent).toContain("src/auth.rs");
    expect(deliverables.textContent).toContain("src/api.rs");
    // Only the paths — the size delta stays out of the row.
    expect(deliverables.textContent).not.toContain("bytes");
  });

  it("omits the row when the result carries no changed_files", () => {
    const cell = renderedCell([
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "call-2", name: "read", arguments: {} }],
      },
      { role: "tool", tool_call_id: "call-2", tool_results: [{ tool_name: "read", output: "file contents" }] },
    ]);
    expect(cell.querySelector(".tc-deliverables")).toBeNull();
  });
});

describe("toolCallCell ANSI emulation", () => {
  function renderedCell(history) {
    state.history = history;
    state.streaming = null;
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.lastRun = null;
    renderChat();
    return chat.querySelector(".tool-call");
  }

  it("renders SGR colors as spans for terminal-ish output", () => {
    const cell = renderedCell([
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "call-1", name: "process_exec", arguments: { command: "cargo test" } }],
      },
      {
        role: "tool",
        tool_call_id: "call-1",
        tool_results: [{ tool_name: "process_exec", output: "\u001b[31mFAIL\u001b[0m" }],
      },
    ]);
    expect(cell).not.toBeNull();
    const output = cell.querySelector(".tc-output");
    expect(output.classList.contains("tc-ansi")).toBe(true);
    expect(output.querySelector(".ansi-fg-red")).not.toBeNull();
    expect(output.textContent).toContain("FAIL");
  });

  it("keeps plain escaped output on the fast path", () => {
    const cell = renderedCell([
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "call-1", name: "process_exec", arguments: { command: "ls" } }],
      },
      {
        role: "tool",
        tool_call_id: "call-1",
        tool_results: [{ tool_name: "process_exec", output: "a < b & c" }],
      },
    ]);
    const output = cell.querySelector(".tc-output");
    expect(output.classList.contains("tc-ansi")).toBe(false);
    expect(output.textContent).toContain("a < b & c");
    expect(output.querySelector("b")).toBeNull(); // no markup injection
  });

  it("collapses a carriage-return progress line to its final state", () => {
    const cell = renderedCell([
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "call-1", name: "process_exec", arguments: { command: "rsync" } }],
      },
      {
        role: "tool",
        tool_call_id: "call-1",
        tool_results: [{ tool_name: "process_exec", output: "10%\r\u001b[K100%" }],
      },
    ]);
    const output = cell.querySelector(".tc-output");
    expect(output.textContent).toContain("100%");
    expect(output.textContent).not.toContain("10%");
  });
});

// NOTE: contextMeter is asserted on its HTML string, not through the DOM:
// happy-dom (the test DOM) breaks nextSibling linking after a <select>, which
// drops a node appended after the model <select> in the morphdom diff — a
// test-env-only artifact (the agent-row puts the meter right after the
// select; real WebKit is unaffected).
describe("contextMeter (header ring)", () => {
  // The meter reads the session-scoped frame the composer ring and the Context
  // window read — so seeding the store is seeding all three.
  function meterWithPressure(cp) {
    resetContextStoreForTest();
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    seedContextFrame("s1", { compressed: false, estimated: null, source: null, ...cp });
    return contextMeter({ session_id: "s1", title: "T" });
  }

  it("fills against the model's full window, with the compaction point in the title", () => {
    // A 1M model at the default 50% threshold: the ring fills against the
    // WINDOW (2%) — quoting the 524k budget made 1M models read at half
    // capacity — and the hover title carries the used/window numbers plus
    // the compaction point.
    const html = meterWithPressure({ tokens: 22_000, budget: 524_288, window: 1_048_576, pressure: 22_000 / 524_288 });
    expect(html).toContain("--ring-pct:2");
    expect(html).toContain("22k / 1.05M tokens");
    // The shared clause wording (C5): same shape the window's pressure
    // line renders, share included.
    expect(html).toContain("compacts at 524k (50%)");
    expect(html).toContain("% of window");
    // The 11px percent label mirrors the ring fill.
    expect(html).toContain('class="context-ring-label">2%<');
  });

  it("keeps the amber/red warning keyed on compaction pressure, not window share", () => {
    // 450k of a 1M window is only a 45% fill, but it is ≥0.8 of the 500k
    // compaction budget — the warning state must still fire.
    const html = meterWithPressure({ tokens: 450_000, budget: 500_000, window: 1_000_000, pressure: 0.9 });
    expect(html).toContain("is-high");
    expect(html).toContain("--ring-pct:45");
  });

  it("marks the over-budget state at pressure ≥ 1.0", () => {
    const html = meterWithPressure({ tokens: 520_000, budget: 500_000, window: 1_000_000, pressure: 1.04 });
    expect(html).toContain("is-over");
  });

  it("falls back to the budget denominator when the payload has no window", () => {
    const html = meterWithPressure({ tokens: 8_000, budget: 16_000, pressure: 0.5 });
    expect(html).toContain("8k / 16k tokens");
    expect(html).toContain("--ring-pct:50");
    expect(html).toContain("% of budget");
    expect(html).not.toContain("compacts at");
  });

  it("names the raw estimate on the face when the two bases diverge (C2)", () => {
    // Anchored 112 vs raw estimate 6250: the ring label carries both bases —
    // the tooltip already did (C2's complaint was tooltip-only).
    const html = meterWithPressure({ tokens: 112, estimated: 6250, budget: 16_000, window: 32_000, pressure: 0.01 });
    expect(html).toContain('class="context-ring-label">0% · est 6.25k<');
    expect(html).toContain("by raw estimate");
  });

  it("keeps the label clean when the bases agree (C2)", () => {
    const html = meterWithPressure({ tokens: 6_240, estimated: 6_250, budget: 16_000, window: 32_000, pressure: 0.2 });
    expect(html).toContain('class="context-ring-label">20%<');
    expect(html).not.toContain("est ");
  });
});

describe("streamingUsageLine never prices a run", () => {
  // The line reports measured facts — tokens and the cache rate. A dollar
  // figure would be a list-price estimate, and the harness cannot know what a
  // provider actually billed, so cost fields on a usage object (stale callers,
  // older payloads) reach no pixel.
  it("keeps the token and cache facts but draws no $ for a priced object", () => {
    const line = streamingUsageLine({
      total: 1200, prompt: 900, completion: 300, cached: 800, retries: 0,
      costUsd: 1.25, pricedCalls: 3, calls: 3,
    });
    expect(line).toContain("1.2k tokens");
    expect(line).toContain("cache 89%");
    expect(line).not.toContain("$");
  });

  it("draws no $ for a partially priced object either", () => {
    const line = streamingUsageLine({
      total: 1200, prompt: 900, completion: 300, cached: 0, retries: 0,
      costUsd: 0.5, pricedCalls: 2, calls: 3,
    });
    expect(line).not.toContain("$");
    // The old partial-price floor marker is gone with the figure.
    expect(line).not.toContain("0.5000");
  });

  it("draws no $ when nothing was priced, and none for legacy usage objects", () => {
    const bare = streamingUsageLine({
      total: 1200, prompt: 900, completion: 300, cached: 0, retries: 0,
      costUsd: null, pricedCalls: 0, calls: 3,
    });
    expect(bare).not.toContain("$");
    const legacy = streamingUsageLine({ total: 5, prompt: 3, completion: 2, retries: 0 });
    expect(legacy).not.toContain("$");
  });
});
