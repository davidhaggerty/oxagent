import { describe, it, expect } from "vitest";

// The shell skeleton state.js's top-level element bindings resolve against
// before the module graph loads (matches analytics.test.js).
document.body.innerHTML = `
  <main id="app">
    <nav id="activityRail"></nav>
    <aside id="threadSidebar"></aside>
    <section id="chatWorkspace"></section>
    <aside id="inspectorPane"></aside>
    <aside id="operationsPanel"></aside>
    <footer id="appFooter"></footer>
  </main>
  <dialog id="modal"><div id="modalContent"></div></dialog>`;

const { runCostModal, runCostLoading, runCostError } = await import("./run-cost.js");
const { streamingUsageLine } = await import("./chat.js");

function parse(html) {
  const tpl = document.createElement("template");
  tpl.innerHTML = html.trim();
  return tpl.content;
}

// The durable line shape the gateway ships (camelCase, the live accumulator's
// own field names): two calls, one with a measured decode window.
const LINE = {
  prompt: 900,
  completion: 300,
  total: 1200,
  cached: 700,
  writes: 0,
  reasoning: 0,
  retries: 0,
  calls: 2,
  decodeMs: 2000,
  reasoningMs: 0,
  contentMs: 0,
  decodeTokens: 300,
  decodeCalls: 1,
  phaseReasoningTokens: 0,
  phaseContentTokens: 0,
  firstTokenMs: 260,
  latencySumMs: 300,
  connectSumMs: 40,
  firstTokenSumMs: 260,
  latencyCalls: 1,
};

const DETAIL = {
  run_id: "run-1",
  session_id: "s-1",
  session_title: "Refactor the importer",
  channel: "chat",
  model: "model-a",
  selected_agent: "researcher",
  status: "completed",
  failed: false,
  started_at: "2026-08-01T10:00:00Z",
  finished_at: "2026-08-01T10:01:00Z",
  duration_ms: 60_000,
  total_tool_calls: 3,
  usage: LINE,
  calls: [
    {
      call: 1,
      prompt: 900,
      completion: 300,
      total: 1200,
      cached: 700,
      writes: 0,
      reasoning: 0,
      retries: 0,
      usage_counted: true,
      first_token_ms: 260,
      connect_ms: 40,
      decode_ms: 2000,
    },
    {
      call: 2,
      prompt: 0,
      completion: 0,
      total: 0,
      cached: 0,
      writes: 0,
      reasoning: 0,
      retries: 0,
      usage_counted: false,
    },
  ],
};

describe("runCostModal", () => {
  it("leads with the transcript's own run-cost line", () => {
    const node = parse(runCostModal(DETAIL));
    const headline = node.querySelector(".streaming-usage");
    // The bubble's builder over the durable line shape: one figure, one
    // rendering, so the drill-down and the transcript cannot disagree.
    const expected = parse(streamingUsageLine(LINE)).querySelector(".streaming-usage");
    expect(headline.textContent).toBe(expected.textContent);
    // ...and that shared line still says what it says.
    expect(headline.textContent).toContain("1.2k tokens");
    expect(headline.textContent).toContain("cache 78%");
    expect(headline.textContent).toContain("150 tok/s");
    expect(headline.textContent).toContain("(1 of 2 calls measured)");
  });

  it("names the run it prices, on the same identity the run table shows", () => {
    const node = parse(runCostModal(DETAIL));
    const facts = node.querySelector(".run-cost-facts").textContent.replace(/\s+/g, " ");
    expect(facts).toContain("Thread");
    expect(facts).toContain("Refactor the importer");
    expect(facts).toContain("researcher · model-a");
    expect(facts).toContain("completed");
    expect(facts).toContain("Tool calls");
    expect(facts).toContain("3");
    // The dialog is titled and named for assistive tech through its heading.
    expect(node.querySelector("#modalTitle").textContent).toBe("Run usage");
  });

  it("renders one row per call, each with its own tokens and windows", () => {
    const node = parse(runCostModal(DETAIL));
    const table = node.querySelector('table[aria-label="Per-call usage"]');
    const rows = table.querySelectorAll("tbody tr");
    expect(rows).toHaveLength(2);
    const first = [...rows[0].querySelectorAll("td")].map((td) => td.textContent.trim());
    expect(first).toEqual(["1", "900", "300", "0", "700", "260ms", "2.0s"]);
  });

  it("reads a call the provider never counted as absence, not a zero bill", () => {
    const node = parse(runCostModal(DETAIL));
    const rows = node.querySelectorAll('table[aria-label="Per-call usage"] tbody tr');
    const second = [...rows[1].querySelectorAll("td")].map((td) => td.textContent.trim());
    expect(second.slice(1)).toEqual(["—", "—", "—", "—", "—", "—"]);
    expect(rows[1].querySelector("td:nth-child(2)").getAttribute("title")).toMatch(
      /no usage for this call/,
    );
    expect(node.textContent).toContain("1 reported no usage");
  });

  it("says a run with no frames has no breakdown instead of an empty table", () => {
    const node = parse(runCostModal({ ...DETAIL, calls: [], usage: { ...LINE, calls: 0 } }));
    expect(node.querySelector('table[aria-label="Per-call usage"]')).toBeNull();
    expect(node.textContent).toContain("kept no per-call usage frames");
  });

  it("prints no dollar figure: spend is not stored per run", () => {
    const node = parse(runCostModal(DETAIL));
    expect(node.textContent).not.toContain("$");
    // It says why, so the absence reads as a decision and not a bug.
    expect(node.textContent).toContain("never dollars");
  });
});

describe("the drill-down's load states", () => {
  it("leaves a retryable dialog when the read fails", () => {
    const node = parse(runCostError("gateway unreachable"));
    expect(node.textContent).toContain("gateway unreachable");
    const retry = node.querySelector('[data-action="open-run-cost"]');
    expect(retry.textContent).toBe("Retry");
  });

  it("shows a spinner while the read is in flight", () => {
    const node = parse(runCostLoading());
    expect(node.querySelector(".spinner")).not.toBeNull();
    expect(node.textContent).toContain("Reading this run's calls");
  });
});
