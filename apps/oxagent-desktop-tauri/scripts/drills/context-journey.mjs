#!/usr/bin/env node
// Live validation — the context-observability journey: the
// composer context popup, the header-meter donut modal, and the /stats slash
// reply are three windows onto ONE contract, so the drill asserts they agree
// with each other and with the gateway's own numbers.
//
// The defect this locks out: the header meter's iteration frames
// priced the message surface only (tools excluded) while the run-start frame,
// the donut, and GET /context all include the tool-schemas surface — the
// meter read ~13% of the real assembled request during a live run and dipped
// below its own run-start frame. The meter/donut agreement check below is the
// red state for that regression.

import { launchApp, createSession, deleteSession, gateway, PROVIDER_PORT } from "./lib.mjs";

function log(...args) { console.log("[context-journey]", ...args); }

// "10.7k" / "9.2k" / "163" → token counts (formatTokens' inverse).
function parseTokens(text) {
  const m = String(text).trim().match(/^([\d.]+)\s*([kKmM])?/);
  if (!m) return null;
  const n = Number(m[1]);
  if (!Number.isFinite(n)) return null;
  const mult = { k: 1e3, m: 1e6 }[String(m[2] || "").toLowerCase()] ?? 1;
  return Math.round(n * mult);
}

const sid = await createSession("context-journey-validation");
log("session", sid);

const { browser, page } = await launchApp(sid);

// The gauge lives in the composer footer, which renders in the app's single
// UI (the interface-level switch is gone) — no opt-in needed before the
// journey.
await page.waitForTimeout(600);

// 1. Fresh popup opens from the composer icon and prices the real assembled
//    estimate (system + tools + briefs carry most of a fresh session's
//    context) — no error state.
const icon = page.locator(".context-window-icon");
if (!(await icon.isVisible())) throw new Error("composer context icon missing");
// C4: a fresh thread's pill must not announce a measured-sounding 0%.
const iconLabel = await icon.getAttribute("aria-label");
log("fresh icon label:", iconLabel);
if (!/unknown/.test(iconLabel)) {
  throw new Error(`fresh-thread icon label "${iconLabel}" asserts a usage number before any run exists — the C4 zero-state`);
}
await icon.click();
await page.waitForTimeout(600);
if (!(await page.locator("#floatWindow-context").count())) throw new Error("context window did not open");
const freshText = (await page.locator("#floatWindow-context .float-window-body").textContent()).trim();
log("fresh popup:", freshText.replace(/\s+/g, " ").slice(0, 140));
if (/Couldn't load context/i.test(freshText)) throw new Error("popup error state on a healthy gateway");
await page.keyboard.press("Escape");
await page.waitForTimeout(250);
if (await page.locator("#floatWindow-context").count()) throw new Error("Esc did not close the context window");

// 2. Live run: the header meter appears and AGREES with GET /context.
await page.locator('textarea[data-input="draft"]').click();
await page.keyboard.type("context journey hello", { delay: 20 });
await page.locator('form[data-form="send-message"] button[type="submit"]').click();
let meter = null;
for (let i = 0; i < 40; i++) {
  if (await page.locator(".context-meter").count()) { meter = page.locator(".context-meter"); break; }
  await page.waitForTimeout(150);
}
if (!meter) throw new Error("header meter never appeared during the run");
// The header meter is a ring + percent; the used/budget pair lives on its
// hover title ("6.9k / 32k tokens (projected)…") — parse from there.
const meterTitle = (await meter.getAttribute("title")) || "";
log("meter title:", meterTitle.replace(/\s+/g, " ").slice(0, 100));
const meterUsed = parseTokens(meterTitle.split("/")[0]);
const meterBudget = parseTokens((meterTitle.split("/")[1] || "").split("tokens")[0]);
if (!meterUsed || !meterBudget) throw new Error(`unparsable meter title: ${meterTitle}`);

const ctxRes = await gateway(`/api/v1/sessions/${sid}/context`);
if (!ctxRes.ok) throw new Error(`GET /context HTTP ${ctxRes.status}`);
const report = (await ctxRes.json()).context ?? {};
const reportTotal = report.total_estimated_tokens ?? 0;
const reportBudget = report.budget_tokens ?? 0;
log("server context: total", reportTotal, "budget", reportBudget);
const ratio = meterUsed / reportTotal;
if (ratio < 0.6 || ratio > 1.5) {
  throw new Error(
    `meter ${meterUsed} disagrees with /context total ${reportTotal} (ratio ${ratio.toFixed(2)}) — tool surface missing from the meter?`
  );
}
// The meter's denominator is the raw WINDOW (deliberately window-first — the
// compaction budget made a 1M-window model read as 524k), while the report's
// budget_tokens is the threshold-scaled compaction budget. Compare like with
// like: the meter's budget must agree with the report's context_window_tokens.
const reportWindow = report.context_window_tokens ?? 0;
if (reportWindow > 0) {
  const wratio = meterBudget / reportWindow;
  if (wratio < 0.9 || wratio > 1.1) {
    throw new Error(`meter budget ${meterBudget} disagrees with report window ${reportWindow}`);
  }
}

// 3. Clicking the meter opens the merged context window (the meter and the
//    composer icon route to the same floating breakdown); the donut agrees
//    with the meter and lists all five categories.
await meter.click();
await page.waitForTimeout(700);
if (!(await page.locator("#floatWindow-context .ctx-donut").count())) throw new Error("context breakdown window did not open");
const legendRows = await page.locator("#floatWindow-context .ctxw-rows li").allTextContents();
log("donut legend:", legendRows.map((r) => r.replace(/\s+/g, " ").trim()));
// The merged body lists only NON-ZERO categories (the old modal rendered
    // all five); a fresh fixture session carries no reasoning tokens yet.
if (!(legendRows.length >= 4 && legendRows.length <= 5)) {
  throw new Error(`context rows expected 4-5 populated categories, got ${legendRows.length}`);
}
const donutUsed = parseTokens(await page.locator("#floatWindow-context .ctx-donut-used").textContent());
log("donut used:", donutUsed);
const dratio = meterUsed / donutUsed;
if (dratio < 0.6 || dratio > 1.5) throw new Error(`donut ${donutUsed} disagrees with meter ${meterUsed} (ratio ${dratio.toFixed(2)})`);
await page.keyboard.press("Escape");
await page.waitForTimeout(250);
if (await page.locator("#floatWindow-context").count()) throw new Error("Esc did not close the breakdown window");

// 4. /stats slash — a durable reply that agrees with GET /stats.
await page.waitForTimeout(4500); // let the live run settle
await page.locator('textarea[data-input="draft"]').click();
await page.keyboard.type("/stats");
await page.locator('form[data-form="send-message"] button[type="submit"]').click();
await page.waitForTimeout(2500);
const transcript = await page.evaluate(() => document.querySelector("#transcript")?.textContent || "");
if (!/run\(s\)/i.test(transcript)) throw new Error("/stats reply did not render in the transcript");
const statsRes = await gateway(`/api/v1/sessions/${sid}/stats`);
const stats = ((await statsRes.json()).stats) ?? {};
log("server stats:", JSON.stringify({ runs: stats.runs, total: stats.total_tokens }));
if ((stats.runs ?? 0) < 1) throw new Error("server /stats shows no runs for the session");
if (!transcript.includes(`${stats.runs} run`)) {
  throw new Error(`/stats reply run count disagrees with the server (${stats.runs})`);
}
// Streamed runs carry real usage (context-loop C8): the fake provider's
// terminal usage chunk feeds the same accounting non-stream runs get. A
// zero here means the fixture's stream ended without usage.
if (!(stats.total_tokens > 0)) {
  throw new Error(`streamed run recorded no token usage (total_tokens ${stats.total_tokens}) — the fake provider's stream is missing its terminal usage chunk`);
}

// 5. Populated window: category rows, the per-session usage line, the By
//    model disclosure, Compact now… action. Outside-click dismisses.
await page.locator(".context-window-icon").click();
await page.waitForTimeout(800);
const popText = (await page.locator("#floatWindow-context .float-window-body").textContent()).replace(/\s+/g, " ").trim();
log("populated popup:", popText.slice(0, 280));
if (!/\d+ run/.test(popText) || !/tokens/.test(popText)) throw new Error("context window missing the session usage line");
if (!/By model/.test(popText)) throw new Error("popup missing the By model disclosure");
// The compaction floor (C10): the populated window carries the labeled
// lower-bound projection above Compact now.
if (!/at least ~[\d.]+[kM]? tokens remain \(static surfaces survive\)/.test(popText)) {
  throw new Error("the context window renders no compaction floor projection (C10)");
}
if (!(await page.locator(".ctxw-compact").count())) throw new Error("popup missing the Compact now… button");
const rows = await page.locator(".ctxw-rows li").count();
if (rows < 3) throw new Error(`popup category rows thin: ${rows}`);
await page.locator("#transcript").click({ position: { x: 20, y: 20 } });
await page.waitForTimeout(300);
if (await page.locator("#floatWindow-context").count()) throw new Error("outside-click did not close the context window");

// 5.5 By-model rows at the window's minimum width (context-loop C1): the
// operator-reported garble — a rigid stats span beside a nowrap id inside a
// 280px-min window. Two REAL runs through two REAL provider profiles (both
// the fake provider, deliberately long model ids) give by_model two rows;
// the window is narrowed through the real east-edge resize gesture (the
// 280px clamp is the product's own minW contract), the disclosure expanded,
// and every row probed for horizontal overflow + id truncation.
const PROBE_MODELS = [
  ["ctx-alpha", "Ctx Alpha", "mimo-v2-6-pro-preview-free-big", ""],
  ["ctx-beta", "Ctx Beta", "deepseek-v4-exf-parent-0703-preview", " cache please"],
];
for (const [profileId, profileName, model, modeSuffix] of PROBE_MODELS) {
  const put = await gateway(`/api/v1/provider-config/providers/${profileId}`, {
    method: "PUT",
    body: JSON.stringify({
      name: profileName,
      role: "small",
      base_url: `http://localhost:${PROVIDER_PORT}/v1`,
      model,
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  if (!put.ok) throw new Error(`provider profile ${profileId}: HTTP ${put.status} — ${await put.text()}`);
  const pin = await gateway(`/api/v1/sessions/${sid}/agent`, { method: "PATCH", body: JSON.stringify({ agent: profileId }) });
  if (!pin.ok) throw new Error(`pin ${profileId}: HTTP ${pin.status} — ${await pin.text()}`);
  await page.locator('textarea[data-input="draft"]').click();
  await page.keyboard.type(`by model ${model} run${modeSuffix}`, { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  let seen = false;
  for (let i = 0; i < 60 && !seen; i++) {
    await page.waitForTimeout(500);
    const statsRes = await gateway(`/api/v1/sessions/${sid}/stats`);
    const byModel = ((await statsRes.json()).stats ?? {}).by_model ?? {};
    // The row must carry real usage, not just exist (context-loop C8): a
    // 0-token row means the stream ended without its terminal usage chunk.
    seen = !!byModel[model] && byModel[model].tokens > 0;
  }
  if (!seen) throw new Error(`by_model never reported ${model} with usage (run did not complete, accounting lags, or the fixture's terminal usage chunk is missing)`);
}
await page.locator(".context-window-icon").click();
await page.waitForTimeout(700);
await page.locator("#floatWindow-context details.ctxw-models summary").click();
await page.waitForTimeout(300);
const winBox = await page.locator("#floatWindow-context").boundingBox();
// The context window opts for the corner grip only (no resizeEdges) — the
// corner is the real affordance; a pure-horizontal drag keeps the height.
const gripBox = await page.locator("#floatWindow-context .float-window-resize").boundingBox();
const gripY = gripBox.y + gripBox.height / 2;
await page.mouse.move(gripBox.x + gripBox.width / 2, gripY);
await page.mouse.down();
await page.mouse.move(gripBox.x + gripBox.width / 2 - (winBox.width - 280), gripY, { steps: 10 });
await page.mouse.up();
await page.waitForTimeout(400);
const rowProbe = await page.evaluate(() => {
  const rows = [...document.querySelectorAll("#floatWindow-context .ctxw-model")];
  const body = document.querySelector("#floatWindow-context .float-window-body");
  return {
    bodyHeight: body ? Math.round(body.getBoundingClientRect().height) : 0,
    rows: rows.map((row) => {
      const name = row.querySelector("[title]");
      const meta = row.querySelector(".ctxw-model-meta");
      // Line-box height at 10px text (~12px): meta ≤ ~26px means ≤2 lines.
      const metaHeight = meta ? Math.round(meta.getBoundingClientRect().height) : 0;
      return {
        model: name ? name.getAttribute("title") : "?",
        rowOverflow: row.scrollWidth > row.clientWidth + 1,
        nameTruncated: name ? name.scrollWidth > name.clientWidth + 1 : false,
        cacheText: row.querySelector(".ctxw-model-cache")?.textContent ?? "",
        metaHeight,
      };
    }),
  };
});
log("by-model rows @min width:", JSON.stringify(rowProbe));
const probe = rowProbe.rows;
if (probe.length < 2) throw new Error(`by-model rows expected >= 2, got ${probe.length}`);
const garbled = probe.filter((p) => p.rowOverflow || p.nameTruncated);
if (garbled.length) {
  throw new Error(
    `${garbled.length}/${rowProbe.length} by-model rows garble at the minimum width — the C1 defect ` +
    `(${garbled.map((g) => `${g.model}: rowOverflow=${g.rowOverflow} nameTruncated=${g.nameTruncated}`).join("; ")})`
  );
}
// Per-model cache honesty (C3 + C13): each row renders a cache regime on
// the face. The plain rows (no breakdown reported) say n/a — never a
// fabricated rate, never silence; the "cache please" row (breakdown
// reported) renders the measured shape with rate + read/write/miss.
const regimeFailures = [];
for (const p of probe) {
  const isMeasuredRow = p.model === "deepseek-v4-exf-parent-0703-preview";
  if (isMeasuredRow) {
    if (!/cache \d+% \(/.test(p.cacheText) || !/read/.test(p.cacheText) || !/write/.test(p.cacheText) || !/miss/.test(p.cacheText)) {
      regimeFailures.push(`${p.model}: expected a measured cache line, got "${p.cacheText.trim()}"`);
    }
  } else if (!/cache n\/a/.test(p.cacheText)) {
    regimeFailures.push(`${p.model}: expected "cache n/a", got "${p.cacheText.trim()}"`);
  }
}
if (regimeFailures.length) {
  throw new Error(`by-model cache regimes wrong (C3/C13): ${regimeFailures.join("; ")}`);
}
// 5.6 Two-basis honesty (context-loop C2): when the report is
// provider-anchored and diverges from the raw estimate, the window's
// pressure line must name the estimate ON THE FACE — the donut's slices
// draw that basis while the hole/bar quote the anchored one. Asserted as a
// face↔data consistency pair (the projection drifts run to run and can
// clamp to 0 — the fixture's tiny reported prompt — in which case the
// surfaces are not divergent and the clause must be absent).
const ctxRes2 = await gateway(`/api/v1/sessions/${sid}/context`);
const rep2 = ((await ctxRes2.json()).context) ?? {};
const anchored = rep2.estimated_tokens_source === "provider_anchored";
const used2 = rep2.projected_total_tokens ?? rep2.total_estimated_tokens ?? 0;
const raw2 = rep2.total_estimated_tokens ?? 0;
const divergent = anchored && used2 > 0 && raw2 > 0 && (used2 > raw2 * 1.15 || used2 < raw2 / 1.15);
const pressureText = (await page.locator("#floatWindow-context .ctxw-pressure").textContent()).replace(/\s+/g, " ").trim();
log("basis + pressure line:", JSON.stringify({ anchored, used: used2, raw: raw2, divergent, pressureText }));
if (divergent && !/raw estimate/.test(pressureText)) {
  throw new Error(`anchored report (used ${used2}, raw ${raw2}) renders "${pressureText}" with no on-face raw-estimate label — the C2 divergence is unlabeled`);
}
if (!divergent && /raw estimate/.test(pressureText)) {
  throw new Error(`pressure line "${pressureText}" names a raw estimate while the report is not divergent (anchored=${anchored}, used=${used2}, raw=${raw2}) — the clause leaked`);
}
// Anchor fidelity (context-loop C9): when the report is provider-anchored,
// the projection must track the raw estimate — a clamp to ~0 means the
// fixture is lying about its prompt size and the anchored regime is
// degenerate.
if (anchored && raw2 > 0 && (used2 < raw2 * 0.5 || used2 > raw2 * 1.5)) {
  throw new Error(`anchored projection ${used2} is not within ±50% of the raw estimate ${raw2} — the fixture's reported prompt is implausible (C9)`);
}
// The meter face carries the same disclosure when it is mounted; post-run
// mounting depends on the stream mirror, so absence here is logged, not
// fatal (the clause is unit-covered in chat-usage.test.js).
if (await page.locator(".context-meter").count()) {
  const meterLabel = (await page.locator(".context-meter .context-ring-label").textContent()).trim();
  log("meter label:", meterLabel);
  if (divergent && !/est/.test(meterLabel)) throw new Error(`meter face label "${meterLabel}" does not carry the estimate beside the anchored percent`);
} else {
  log("meter not mounted post-run — meter face clause is unit-covered");
}
// C14 happy path: with the anchor live (the probe runs guaranteed it),
// the /status reply carries the Provider-anchored line with a humanized
// basis — never the raw enum. (/status is the context-bearing reply; the
// /stats reply is the runs/models/cache aggregate.)
await page.locator('textarea[data-input="draft"]').click();
await page.keyboard.type("/status");
await page.locator('form[data-form="send-message"] button[type="submit"]').click();
await page.waitForTimeout(2500);
const transcript2 = await page.evaluate(() => document.querySelector("#transcript")?.textContent || "");
const anchored2 = transcript2.match(/Provider-anchored estimate: ~\d+ tokens \(([^)]+)\)/);
log("anchored line paren (post-probe /status):", anchored2 ? anchored2[1] : "absent");
if (!anchored2) {
  throw new Error("the /status reply carried no Provider-anchored line even though the session is anchored (C14 pre-condition)");
}
if (anchored2[1] !== "provider-anchored") {
  throw new Error(`the /status reply's anchored paren reads "(${anchored2[1]})" — developer enum leaking into operator output (C14)`);
}
await page.keyboard.press("Escape");
await page.waitForTimeout(250);
if (await page.locator("#floatWindow-context").count()) throw new Error("Esc did not close the context window after the by-model probe");

// 6. No error banner / drop card leaked through the whole journey.
const bodyText = await page.evaluate(() => document.body.textContent || "");
if (/connection to the gateway dropped/i.test(bodyText)) throw new Error("drop card leaked into the journey");

log("cleanup DELETE", await deleteSession(sid));

log("LIVE VALIDATION PASSED");
await browser.close();
