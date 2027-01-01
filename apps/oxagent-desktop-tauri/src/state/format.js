// Pure formatting + display helpers: HTML escaping, date/duration/token
// formatting, status classification, and the tiny HTML-fragment helpers (pill,
// metric, empty) the render modules compose views from. No state mutation —
// these are transforms over their arguments (a couple read `state` for display
// labels and are noted inline).

import { state, providers } from "./core.js";

/* ─── HTML escaping + fragments ─── */

export const esc = (value) => String(value ?? "")
  .replaceAll("&", "&amp;").replaceAll("<", "&lt;")
  .replaceAll(">", "&gt;").replaceAll('"', "&quot;");

export const lines = (value) => String(value || "").split("\n").map((line) => line.trim()).filter(Boolean);

export function empty(text) {
  return `<p class="empty">${esc(text)}</p>`;
}

export function formData(form) {
  return Object.fromEntries(new FormData(form).entries());
}

/// The human label for the endpoint a model profile runs on: a shared
/// connection's display name, else the base URL's host, else a neutral
/// catch-all. The header picker's optgroups and the wizard cards both name
/// Endpoints through this so the two surfaces can't drift.
export function endpointLabel(agent, connections = []) {
  if (agent?.connection) {
    const connection = (connections || []).find((c) => c.id === agent.connection);
    // A binding we can resolve names the connection. One we cannot — a stale
    // `connections` snapshot or a dangling ref — must never print the raw
    // connection id: it is an internal slug, and every surface that renders
    // this label upper-cases it, so a slug reads as a confident-looking
    // provider name that can name a different endpoint than the model
    // actually runs on. Fall through to the resolved base_url, which the
    // provider payload always carries for a bound profile.
    if (connection) {
      return connection.display_name || connection.id || connection.base_url || "Other endpoints";
    }
  }
  try {
    return new URL(String(agent?.base_url || "")).host;
  } catch {
    return "Other endpoints";
  }
}

export function slug(value) {
  return String(value || "").toLowerCase().trim().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}

// Canonical hyphenated UUIDv4 (8-4-4-4-12 hex, lowercase). OxAgent session ids
// (including swarm child sessions) are minted as `Uuid::new_v4().to_string()`,
// so any id that doesn't match this shape did not come from the server and must
// be rejected before being interpolated into a URL path or rendered into a
// data attribute. See AUDIT_REPORT.md [P1] resolve-child-approval injection.
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
export function isUuid(value) {
  return typeof value === "string" && UUID_RE.test(value.trim());
}

/// Placeholder title for a brand-new thread. Unique per creation (time-stamped)
/// so a fresh rail never shows N identical "New Thread" rows sitting under a
/// button labeled "New Thread" — the operator's naming-collision finding. The
/// gateway's LLM-title poll replaces it after the first run.
export function freshThreadTitle(date = new Date()) {
  const hh = String(date.getHours()).padStart(2, "0");
  const mm = String(date.getMinutes()).padStart(2, "0");
  return `New Thread · ${hh}:${mm}`;
}

/// What a profile row calls itself: the operator's name when they gave one,
/// else the label the runtime derived from the model (an unnamed profile is
/// named for its model), else the id for a profile that hasn't picked a model
/// yet. Every provider surface labels rows through this so one profile can't
/// read three different ways across the picker, the provider list, and the
/// wizard.
export function profileLabel(profile) {
  const named = String(profile?.display_name || profile?.name || "").trim();
  if (named) return named;
  return String(profile?.model || profile?.agent_id || profile?.id || "").trim();
}

/// The model as a *detail* line — empty when the row's label already states it
/// (an auto-labeled profile is named for its model, so repeating it beneath the
/// name is noise; surfaces drop the line instead of printing it twice).
export function modelDetail(profile) {
  const model = String(profile?.model || "").trim();
  return model && model !== profileLabel(profile) ? model : "";
}

/* ─── Dates + durations ─── */

export function dateText(value, compact = false) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return compact
    ? date.toLocaleDateString(undefined, { month: "short", day: "numeric" })
    : date.toLocaleString();
}

// A chat-transcript timestamp: the full locale string on every
// bubble read like a log line — today's messages show just the time, this
// year's show 'Aug 1 · 7:33 PM', older ones the date. The hover title keeps
// The full instant.
export function chatTimeText(value) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const now = new Date();
  if (date.toDateString() === now.toDateString()) {
    return date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  }
  if (date.getFullYear() === now.getFullYear()) {
    return date.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  }
  return date.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

// A compact sidebar recency label: relative while fresh —
// "now" → "5m" → "3h" → "2d" — then the calendar date ("Aug 1"), with the
// year joining once the date goes stale ("Aug 1, 2025"). Long absolute
// stamps ("Aug 1 at 6:14 PM") crowded the 260px rail rows; the full instant
// rides the row's title attribute, so precision is one hover away.
//
// Memoized on a minute bucket: every sidebar render formats one label per
// row (500 rows × two locale formats per repaint — toLocaleDateString is not
// cheap), and the output for a given value can only change when the minute
// flips ("now" → "1m" is the finest-grained transition), so a (value,
// minute-bucket) key is exactly as fresh as re-formatting.
const railTimeCache = new Map();
export function railTimeText(value) {
  if (!value) return "";
  const bucket = Math.floor(Date.now() / 60_000);
  const cached = railTimeCache.get(value);
  if (cached?.bucket === bucket) return cached.text;
  const text = formatRailTimeText(value);
  if (railTimeCache.size >= 4096) railTimeCache.clear();
  railTimeCache.set(value, { bucket, text });
  return text;
}

function formatRailTimeText(value) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const mins = Math.floor((Date.now() - date.getTime()) / 60000);
  if (mins < 1) return "now";
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 60) return `${days}d`;
  const sameYear = date.getFullYear() === new Date().getFullYear();
  return date.toLocaleDateString(undefined, sameYear
    ? { month: "short", day: "numeric" }
    : { year: "numeric", month: "short", day: "numeric" });
}

// A compact but unambiguous run timestamp. Unlike dateText(..., true), this
// includes the time so multiple runs of the same benchmark remain distinct.
export function dateTimeText(value) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

// The full-precision instant: year + short date +
// seconds, for title attributes and visible meta where ambiguity between
// Years or same-minute events matters. Single-sourced in — six
// render sites carried byte-identical copies of this options object that
// would otherwise drift independently.
//
// Memoized forever on the input value: the output is time-independent, and
// every sidebar row + transcript bubble computes it on every render.
const fullInstantCache = new Map();
export function fullInstantText(value) {
  if (!value) return "";
  let text = fullInstantCache.get(value);
  if (text === undefined) {
    text = formatFullInstantText(value);
    if (fullInstantCache.size >= 4096) fullInstantCache.clear();
    fullInstantCache.set(value, text);
  }
  return text;
}

function formatFullInstantText(value) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, { year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit" });
}

// 134 -> "2m 14s", 48 -> "48s", 3750 -> "1h 02m".
export function humanDuration(totalSeconds) {
  const secs = Math.max(0, Math.round(totalSeconds));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  if (mins < 60) return `${mins}m ${String(remSecs).padStart(2, "0")}s`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return `${hours}h ${String(remMins).padStart(2, "0")}m`;
}

// 1024 → "1.0 KB", 1536 → "1.5 KB", 42_000 → "41 KB", 2_400_000 → "2.3 MB".
// One decimal below 10, integer at and above — the family every byte size on
// screen renders through.
export function formatBytes(n) {
  if (!Number.isFinite(n) || n < 0) return "—";
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = n;
  let unit = -1;
  do {
    value /= 1024;
    unit += 1;
  } while (value >= 1024 && unit < units.length - 1);
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
}

// 920 → "920", 1500 → "1.5k", 12_400 → "12.4k", 22_000 → "22k",
// 1_050_000 → "1.05M", 1_200_000_000 → "1.2B" — three significant digits with
// trailing zeros trimmed, escalating k → M → B → T so no aggregate ever reads
// "1200M" (the analytics surfaces render fleet totals through this).
export function formatTokens(n) {
  if (n === 0) return "0";
  if (n < 1000) return n.toString();
  const units = ["k", "M", "B", "T"];
  let value = n;
  let unit = -1;
  do {
    value /= 1000;
    unit += 1;
  } while (value >= 1000 && unit < units.length - 1);
  let text = value.toFixed(value < 10 ? 2 : value < 100 ? 1 : 0);
  if (text.includes(".")) text = text.replace(/\.?0+$/, "");
  return `${text}${units[unit]}`;
}

// The shared run/tool duration policy (single-sourced in from the
// analytics variant, the most-disciplined of the three hand-rolled copies):
// ms precision under a second, one decimal to 10s, integer to a minute, then
// the human scale — "820ms", "4.2s", "42s", "4m 57s", "1h 02m". A raw
// "2663.0s" reads as an uptime log, not a duration; surfaces needing the
// exact value put it in a hover title.
export function durationMsText(ms) {
  if (ms === null || ms === undefined) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms >= 10_000 ? 0 : 1)}s`;
  return humanDuration(ms / 1000);
}

// The OS window title: the active thread's name so window
// switchers distinguish juggled threads, the app name alone when none is.
export function documentTitle(session) {
  return session?.title ? `${session.title} — OxAgent` : "OxAgent";
}

// The shared decode-rate policy: whole tok/s at 10 and above, one decimal
// below it — "111 tok/s", "2.4 tok/s". A rate is a measurement, and a
// measurement's rendered precision is not the measurement's precision:
// "50.0 tok/s" claims a tenth of a tok/s that a whole-number rate never
// had, and a sub-1 rate rounded up to a whole number reads as a different
// speed (0.4 tok/s is not 1 tok/s). The same rule lives in
// `runtime::session_stats::decode_throughput_text`, and both sides' tests
// pin the same expected strings, so the surfaces cannot drift apart.
export function formatDecodeRate(rate) {
  if (!Number.isFinite(rate) || rate < 0) return "";
  if (rate >= 10) return `${Math.round(rate)} tok/s`;
  return `${rate.toFixed(1)} tok/s`;
}

// The coverage clause a rate carries when it covers only part of its cohort:
// " (2777 of 3699 steps measured)". Empty when the rate covers everything —
// the clause would be noise — and "measured" is what tells the reader the
// uncovered steps are unmeasured rather than instant.
export function decodeCoverageClause(measured, total, unit = "steps") {
  if (!Number.isFinite(measured) || !Number.isFinite(total)) return "";
  if (measured <= 0 || measured >= total) return "";
  return ` (${measured} of ${total} ${unit} measured)`;
}

/* ─── Status classification ─── */

// → "good" | "bad" | "live" | "".
// Run status describes *completion*, not quality: complete/partial/failed/
// cancelled are terminal; running/queued are live. A run's quality is carried
// by its score band (see scoreBand), so "complete" alone says nothing about how
// well the model did. We color "complete" neutral here and let scoreBand drive
// the quality coloring — using statusClass for a run would paint a low-scoring
// complete run green, which is misleading.
export function statusClass(value) {
  const text = String(value || "").toLowerCase();
  // Task-level "passed"/"done" still maps to good (it's a per-task quality flag,
  // not a run-level completion status).
  if (["passed", "succeeded", "healthy", "ok", "ready", "done"].includes(text)) return "good";
  if (["failed", "blocked", "degraded", "error", "canceled", "cancelled"].includes(text)) return "bad";
  if (["running", "queued", "awaiting_approval", "active"].includes(text)) return "live";
  // "complete"/"partial"/"completed" are terminal run statuses whose quality
  // is shown via scoreBand, so they get no status-pill color of their own.
  return "";
}

// Map a score in [0, 1] to a discrete color band. Mirrors the CLI's
// score_color (crates/cli/src/style.rs): green ≥ 80%, amber 50–79%, red < 50%.
// Use this — not statusClass(run.status) — whenever you're coloring a run by
// how well it actually did; status only gives the bucket (passed/partial/
// failed) for filtering, not the quality signal.
export function scoreBand(score) {
  const s = Number(score) || 0;
  if (s >= 0.8) return "good";
  if (s >= 0.5) return "warn";
  return "bad";
}

/// Truncate `text` to `max` characters, trimming whitespace first and appending
/// a single ellipsis glyph (`…`) when truncated. The single source of truth for
/// text previews across the app — replaces the divergent local copies that
/// disagreed on trimming (some trimmed, some didn't), the ellipsis glyph (`…`
/// vs `...`), and the slice math (`max-1` vs `max-3`). Not for tool-output
/// truncation, which carries a byte-count suffix (see truncateToolOutput).
export function truncateText(text, max) {
  const t = String(text || "").trim();
  if (t.length <= max) return t;
  return `${t.slice(0, max - 1)}…`;
}

/* ─── Small display helpers (read `state` for labels) ─── */

/**
 * Whether a fleet agent is usable, composed from two metadata-only signals so
 * the result never depends on resolving an OS keychain secret:
 *   - reachable: the endpoint answered (unauthenticated probe — `healthy` /
 *     a "healthy"/"ready"/"ok" status). A cloud host that 401's still counts
 *     as reachable.
 *   - auth-configured OR local: `auth_configured` mirrors the backend's
 *     persisted `secret_configured` flag; local servers (LM Studio/Ollama) need
 *     no key. A cloud provider whose key is configured is usable even when the
 *     unauthenticated reachability probe failed.
 *
 */
export function agentUsable(agent) {
  if (!agent) return false;
  const reachable = Boolean(agent.healthy)
    || ["healthy", "ready", "ok"].includes(String(agent.status).toLowerCase());
  const source = `${agent.provider_type || ""} ${agent.base_url || ""}`.toLowerCase();
  const isLocal = source.includes("local") || source.includes("localhost") || source.includes("127.0.0.1");
  return reachable || isLocal || Boolean(agent.auth_configured);
}

/**
 * Compose a provider row with its live fleet agent (when one exists) so
 * `agentUsable` sees provider_type/base_url/auth_configured even when the
 * live row is stale or absent. Single source for the wizard model grid and
 * the Providers modal health badges — the two surfaces must not drift on
 * what "ready" means.
 */
export function providerHealthy(provider, liveAgent) {
  return agentUsable({
    ...liveAgent,
    provider_type: liveAgent?.provider_type ?? provider.provider_type,
    base_url: liveAgent?.base_url ?? provider.base_url,
    auth_configured: liveAgent?.auth_configured ?? provider.api_key_configured,
  });
}

/// The profiles an OFFER surface may present. An archived profile is a model
/// the operator retired: its catalog row stays (recorded runs, logs, and
/// artifacts resolve through it, and the Providers modal lists it apart) but
/// nothing offers it — no picker, no worker roster, and no benchmark run
/// target. The composer adds one exception on top of this set: the profile a
/// thread is already pinned to stays visible, wearing an `archived` badge.
export function offeredProviders() {
  return providers().filter((provider) => !provider.archived);
}

/// The agent ids of archived profiles — the picks an offer surface must drop
/// when a selection list predates (or outlives) the retirement.
export function archivedProviderIds() {
  return providers().filter((provider) => provider.archived).map((provider) => provider.agent_id);
}

/// A short, human-readable label for a session's project_root — used as the
/// group heading when the thread sidebar is in "project" mode. Falls back to
/// "Unsorted" when the session has no explicit root (the common auto-derived
/// case). Returns the last path segment when available, else the full path.
export function projectGroupLabel(projectRoot) {
  const raw = String(projectRoot || "").trim();
  if (!raw) return "Unsorted";
  const segments = raw.replace(/\\/g, "/").split("/").filter(Boolean);
  return segments[segments.length - 1] || raw;
}


/* ─── HTML fragment builders ─── */

export function pill(value) {
  return `<span class="pill ${statusClass(value)}">${esc(value || "unknown")}</span>`;
}

export function metric(label, value, tone = "") {
  return `<div class="metric ${tone}"><strong>${esc(value)}</strong><span>${esc(label)}</span></div>`;
}
