// The per-run usage drill-down: what ONE run measured — its identity, the
// durable usage line the transcript hangs under that run's answer, and the
// per-call rows that line was folded from.
//
// The headline is `streamingUsageLine` over the durable line — the transcript's
// own builder on the transcript's own line shape — so the drill-down and the
// bubble cannot disagree about what a run measured. The rows beneath are the
// calls that line counted, each carrying its own tokens and measured windows.
// No dollar figure is minted here, or anywhere in this app: the harness holds
// only a list-price estimate and cannot know what the provider billed, so the
// drill-down reports tokens, cache, and time. No per-call rate is minted here
// either: a rate has one definition in this product (the line's blended cohort,
// with its coverage clause), and a second one beside it would invite a
// comparison the numbers do not support — the blend is a token-weighted sum,
// not the mean of the rows.

import { esc } from "../state.js";
import { dateText, durationMsText, formatTokens } from "../state/format.js";
import { modalLoadError, modalHead } from "./_internal.js";
import { streamingUsageLine } from "./chat.js";

/// The dialog while the drill-down's read is in flight. The read is a store
/// round-trip, and an empty dialog would read as a broken click.
export function runCostLoading() {
  return `${modalHead({ title: "Run usage" })}<p class="empty"><span class="spinner" aria-hidden="true"></span> Reading this run's calls…</p>`;
}

/// The dialog when the read failed: the message and an in-place Retry, so a
/// flaky gateway leaves a retryable surface instead of a vanished dialog plus a
/// transient toast.
export function runCostError(message) {
  return `${modalHead({ title: "Run usage" })}${modalLoadError(message, "open-run-cost")}`;
}

/// One run's cost drill-down, as a modal body.
export function runCostModal(detail) {
  const usage = (detail && detail.usage) || {};
  const calls = Array.isArray(detail && detail.calls) ? detail.calls : [];
  const facts = [
    ["Thread", esc(detail.session_title || detail.session_id || "—")],
    [
      "Model",
      esc(
        detail.selected_agent
          ? `${detail.selected_agent} · ${detail.model || ""}`
          : detail.model || "—",
      ),
    ],
    [
      "Status",
      detail.failed
        ? `<span class="analytics-failed">${esc(detail.status || "—")}</span>`
        : esc(detail.status || "—"),
    ],
    ["Started", esc(dateText(detail.started_at))],
    ["Duration", esc(durationMsText(detail.duration_ms))],
    ["Tool calls", esc(String(detail.total_tool_calls ?? 0))],
  ];
  const uncounted = calls.filter((call) => call.usage_counted === false).length;
  // A run with no frames keeps no call rows: its line is the run row's own
  // totals, the only record that run has — so the panel says that rather than
  // rendering an empty table that reads as "this run made no calls".
  const breakdown = calls.length === 0
    ? `<p class="muted">This run kept no per-call usage frames, so the line above is its run row's own totals — the only record it has. There is no call breakdown to show.</p>`
    : `<div class="analytics-table-scroll" tabindex="0"><table class="leaderboard-table" aria-label="Per-call usage"><thead><tr><th scope="col">Call</th><th scope="col">Prompt</th><th scope="col">Completion</th><th scope="col">Reasoning</th><th scope="col">Cache hit</th><th scope="col">First token</th><th scope="col">Decode</th></tr></thead><tbody>${calls.map(callRow).join("")}</tbody></table></div>
      <p class="muted">These ${calls.length} call${calls.length === 1 ? "" : "s"} are the ones the line above was folded from${uncounted ? `; ${uncounted} reported no usage and carry no figures` : ""}. Spend is not stored per run, and only a list-price estimate could be computed from these tokens — the provider bills on its own terms — so this surface reports tokens, cache, and time, never dollars.</p>`;
  return `${modalHead({ title: "Run usage", subtitle: detail.run_id || "" })}
    <div class="run-cost">
      <dl class="run-cost-facts">${facts
        .map(([label, value]) => `<div><dt>${esc(label)}</dt><dd>${value}</dd></div>`)
        .join("")}</dl>
      ${streamingUsageLine(usage)}
      ${breakdown}
    </div>`;
}

/// One call's row: its own tokens and measured windows. A call whose provider
/// never reported usage carries zero tokens — absence, not a measured zero — so
/// its figures read as an em dash and never as a zero bill.
function callRow(call) {
  const counted = call.usage_counted !== false;
  const tokens = (value, title) =>
    counted
      ? `<td class="num" title="${esc(title)}">${esc(formatTokens(Number(value) || 0))}</td>`
      : `<td class="num" title="The provider reported no usage for this call — unmeasured, not zero">—</td>`;
  const window = (value, title) =>
    value == null
      ? `<td class="num" title="${esc(title)}">—</td>`
      : `<td class="num" title="${esc(`${title}: ${value} ms`)}">${esc(durationMsText(value))}</td>`;
  return `<tr><td class="num">${esc(String(call.call ?? ""))}</td>${tokens(call.prompt, "Provider-reported prompt tokens for this call")}${tokens(call.completion, "Provider-reported completion tokens for this call")}${tokens(call.reasoning, "Provider-reported reasoning tokens for this call")}${tokens(call.cached, "Provider-reported cache-hit input tokens for this call")}${window(call.first_token_ms, "Wait before this call's first output")}${window(call.decode_ms, "Streaming decode window for this call")}</tr>`;
}
