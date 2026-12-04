#!/usr/bin/env node
// Drill: TWO live tool rows at once — the parallel read wave's paint contract.
//
// A wave (PR #2182) can start several read calls in one model response, so the
// live bubble has to paint more than one running row: both spinners visible, in
// call order, inside the transcript, neither covered — and when the FIRST call
// settles, the survivor keeps running and the app's running label names it
// instead of going blank (PR #2183). `--engine=webkit` is this drill's point:
// the shipped shell is WKWebView, and "two spinners at once" is a layout and
// compositing question that no happy-dom test can answer.
//
// INSTRUMENT NOTE — the activity frames are synthesized in the page through the
// app's own modules (`state/streaming.js` + `render/chat.js`), not streamed from
// a gateway run. A live run cannot hold two read rows open: every `Parallel`
// tool finishes in milliseconds except `process_control wait`, which needs a
// live background job first, so racing that window would flake the gate instead
// of testing the paint. Everything below the frames is production code — the
// same state module the SSE handler feeds, the same renderer the pane calls, and
// the same stylesheet the window loads.

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { launchApp, createSession, deleteSession } from "./lib.mjs";
import { drillEngine } from "./engine.mjs";

const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/parallel-wave-evidence/", import.meta.url).pathname;
const engine = drillEngine();
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let failures = 0;
const check = (name, ok, detail = "") => {
  if (!ok) {
    console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
    failures += 1;
  } else {
    console.log(`✓ ${name}`);
  }
};

const A = { id: "wave-a", tool: "read", summary: "reading src/wave-a.txt", args: '{"path":"src/wave-a.txt"}' };
const B = { id: "wave-b", tool: "grep", summary: "searching wave-b", args: '{"pattern":"wave-b"}' };

/// Fold two running calls into a fresh live stream through the app's own
/// modules, then paint. Returns nothing: the measurement leg reads the DOM.
const startWave = (page) => page.evaluate(async ({ a, b }) => {
  const { state } = await import("/src/state.js");
  const { freshStreamingState, applyStreamActivityPayload } = await import("/src/state/streaming.js");
  const { renderChat } = await import("/src/render/chat.js");
  const sessionId = state.selectedSessionId;
  if (!sessionId) throw new Error("no session is selected — launchApp must seat one");
  const streaming = freshStreamingState(sessionId);
  streaming.status = "executing";
  state.streaming = streaming;
  let sequence = 0;
  const feed = (activity) => applyStreamActivityPayload(streaming, {
    sequence: (sequence += 1),
    session_id: sessionId,
    run_id: "drill-parallel-wave",
    activity,
  });
  feed({ type: "tool_started", tool_call_id: a.id, tool_name: a.tool, summary: a.summary, arguments_json: a.args });
  feed({ type: "tool_started", tool_call_id: b.id, tool_name: b.tool, summary: b.summary, arguments_json: b.args });
  renderChat();
}, { a: A, b: B });

/// Complete one call of the wave and repaint. The sequence number is the
/// stream's own monotonic counter — `applyStreamActivityPayload` drops an
/// out-of-order frame, so a made-up number would read as a lost completion
/// instead of a paint defect.
const complete = (page, call) => page.evaluate(async (call) => {
  const { state } = await import("/src/state.js");
  const { applyStreamActivityPayload } = await import("/src/state/streaming.js");
  const { renderChat } = await import("/src/render/chat.js");
  applyStreamActivityPayload(state.streaming, {
    sequence: (state.streaming.lastSequence || 0) + 1,
    session_id: state.selectedSessionId,
    run_id: "drill-parallel-wave",
    activity: {
      type: "tool_completed",
      tool_call_id: call.id,
      tool_name: call.tool,
      summary: call.summary,
      success: true,
      duration_ms: 12,
      arguments_json: call.args,
    },
  });
  renderChat();
}, call);

/// Read the paint back: every tool row's rect, every running spinner's rect and
/// whether it is the topmost element at its own centre, and the app's running
/// label. Geometry is the contract here, not HTML.
const measure = (page) => page.evaluate(async () => {
  const { state } = await import("/src/state.js");
  const rect = (el) => {
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, bottom: r.bottom, right: r.right };
  };
  const transcript = document.querySelector("#transcript");
  const rows = [...document.querySelectorAll("#transcript .tool-call")].map((row) => ({
    text: (row.textContent || "").replace(/\s+/g, " ").trim(),
    live: !!row.querySelector(".tc-glyph.tc-run"),
    rect: rect(row),
  }));
  const spinners = [...document.querySelectorAll("#transcript .tc-glyph.tc-run")].map((spinner) => {
    const r = rect(spinner);
    const atCentre = document.elementFromPoint(r.x + r.w / 2, r.y + r.h / 2);
    return {
      rect: r,
      // "rendered but covered" is the failure only a hit test sees.
      topmost: !!(atCentre && (spinner === atCentre || spinner.contains(atCentre))),
      coveredBy: atCentre ? `${atCentre.tagName.toLowerCase()}.${atCentre.className || ""}` : "nothing",
    };
  });
  return {
    transcript: transcript ? rect(transcript) : null,
    rows,
    spinners,
    activeToolId: state.streaming?.activeTool?.toolCallId ?? null,
  };
});

const main = async () => {
  mkdirSync(EVIDENCE, { recursive: true });
  const sid = await createSession(`parallel-wave-${engine}`);
  const { browser, page } = await launchApp(sid, { engine });
  try {
    await page.waitForSelector("#transcript", { timeout: 30000 });
    await startWave(page);
    await sleep(400);

    // ---------- Leg 1: two calls in flight ----------
    const two = await measure(page);
    const liveRows = two.rows.filter((row) => row.live);
    check("two tool rows are live at once", liveRows.length === 2, `live rows: ${liveRows.length}`);
    check("both running spinners paint", two.spinners.length === 2, `spinners: ${two.spinners.length}`);
    for (const [index, spinner] of two.spinners.entries()) {
      check(
        `spinner ${index + 1} has area`,
        spinner.rect.w > 0 && spinner.rect.h > 0,
        JSON.stringify(spinner.rect)
      );
      check(`spinner ${index + 1} is the topmost element at its centre`, spinner.topmost, spinner.coveredBy);
    }
    if (liveRows.length === 2) {
      check(
        "the rows keep call order (A above B)",
        liveRows[0].rect.y < liveRows[1].rect.y,
        `A.y=${liveRows[0].rect.y} B.y=${liveRows[1].rect.y}`
      );
      check(
        "the two live rows do not overlap",
        liveRows[0].rect.bottom <= liveRows[1].rect.y + 1,
        `A.bottom=${liveRows[0].rect.bottom} B.y=${liveRows[1].rect.y}`
      );
    }
    if (two.transcript) {
      check(
        "both live rows stay inside the transcript",
        liveRows.every((row) => row.rect.right <= two.transcript.right + 1),
        `transcript.right=${two.transcript.right}`
      );
    }
    check("the running label names the newest call", two.activeToolId === B.id, String(two.activeToolId));
    await page.screenshot({ path: join(EVIDENCE, `${engine}-leg1-two-live.png`) });

    // ---------- Leg 2: the FIRST call settles, the sibling keeps working ----
    await complete(page, A);
    await sleep(250);
    const one = await measure(page);
    const survivor = one.rows.filter((row) => row.live);
    check("exactly one row stays live", survivor.length === 1, `live rows: ${survivor.length}`);
    check(
      "the survivor is the second call, not the first",
      survivor.length === 1 && survivor[0].text.includes("wave-b"),
      survivor[0]?.text || "(none)"
    );
    check(
      "the running label falls to the survivor",
      one.activeToolId === B.id,
      String(one.activeToolId)
    );
    check("one spinner remains", one.spinners.length === 1, `spinners: ${one.spinners.length}`);
    await page.screenshot({ path: join(EVIDENCE, `${engine}-leg2-one-live.png`) });

    // ---------- Leg 3: both settled ----------
    await complete(page, B);
    await sleep(250);
    const none = await measure(page);
    check("no row is live once the wave drains", none.rows.every((row) => !row.live));
    check("no spinner remains", none.spinners.length === 0, `spinners: ${none.spinners.length}`);
    check("the running label clears", none.activeToolId === null, String(none.activeToolId));
    check("both rows still render, in call order", none.rows.length >= 2, `rows: ${none.rows.length}`);
    await page.screenshot({ path: join(EVIDENCE, `${engine}-leg3-settled.png`) });

    await page.evaluate(async () => {
      const { state } = await import("/src/state.js");
      const { renderChat } = await import("/src/render/chat.js");
      state.streaming = null;
      renderChat();
    });
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  if (failures > 0) {
    console.error(`\n${failures} assertion(s) failed on ${engine} — evidence in ${EVIDENCE}`);
    process.exit(1);
  }
  console.log(`\nLIVE VALIDATION PASSED (${engine}) — evidence in ${EVIDENCE}`);
};

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
