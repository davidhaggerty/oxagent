// Tests for the pure formatting helpers in state/format.js. The freshThreadTitle
// placeholder is the naming-collision fix: a fresh rail of threads must never
// show N identical "New Thread" rows (operator audit finding) — each creation
// seeds a unique, time-stamped placeholder that the gateway's LLM-title poll
// replaces after the first run.

import { describe, it, expect, vi, afterEach } from "vitest";
import { freshThreadTitle, chatTimeText, railTimeText, dateTimeText, fullInstantText, humanDuration, durationMsText, formatBytes, formatTokens, documentTitle, endpointLabel, formatDecodeRate, decodeCoverageClause } from "./format.js";

describe("formatDecodeRate", () => {
  it("reads whole tok/s at 10 and above, one decimal below it", () => {
    // The shared policy every decode-rate surface renders through: a rate is
    // a measurement, and "50.0 tok/s" claims a tenth of a tok/s that a
    // whole-number rate never had.
    expect(formatDecodeRate(111.42)).toBe("111 tok/s");
    expect(formatDecodeRate(50)).toBe("50 tok/s");
    expect(formatDecodeRate(9.6)).toBe("9.6 tok/s");
    expect(formatDecodeRate(2.44)).toBe("2.4 tok/s");
  });

  it("never rounds a sub-1 rate up to a whole tok/s", () => {
    // The floor this replaces read 0.4 tok/s as "1 tok/s" — a different
    // speed, stated as a fact.
    expect(formatDecodeRate(0.4)).toBe("0.4 tok/s");
    expect(formatDecodeRate(0.04)).toBe("0.0 tok/s");
  });

  it("renders nothing for a rate that is not a measurement", () => {
    expect(formatDecodeRate(null)).toBe("");
    expect(formatDecodeRate(undefined)).toBe("");
    expect(formatDecodeRate(NaN)).toBe("");
    expect(formatDecodeRate(-1)).toBe("");
  });
});

describe("decodeCoverageClause", () => {
  it("names the cohort a rate covers when it covers only part of it", () => {
    expect(decodeCoverageClause(2777, 3699)).toBe(" (2777 of 3699 steps measured)");
  });

  it("stays silent when the rate covers everything", () => {
    expect(decodeCoverageClause(10, 10)).toBe("");
    expect(decodeCoverageClause(0, 10)).toBe("");
    expect(decodeCoverageClause(undefined, undefined)).toBe("");
  });
});

describe("endpointLabel", () => {
  it("names a profile's resolved connection", () => {
    const connections = [{ id: "or", display_name: "OpenRouter", base_url: "https://openrouter.ai/api/v1" }];
    expect(endpointLabel({ connection: "or", base_url: "https://openrouter.ai/api/v1" }, connections)).toBe("OpenRouter");
  });

  it("falls back to the connection id when it has no display name", () => {
    const connections = [{ id: "or", base_url: "https://openrouter.ai/api/v1" }];
    expect(endpointLabel({ connection: "or", base_url: "https://openrouter.ai/api/v1" }, connections)).toBe("or");
  });

  it("never prints a raw connection slug when the binding cannot be resolved", () => {
    // The mismatch the operator hit: a model whose profile is bound to a
    // connection that is missing from the (stale) connections list must
    // name the endpoint it actually resolves to — the base_url host — not
    // the internal slug, which every surface renders upper-cased as a
    // confident-looking provider name.
    const profile = { connection: "omlx", base_url: "https://openrouter.ai/api/v1", model: "deepseek/deepseek-v4.1-flash" };
    expect(endpointLabel(profile, [])).toBe("openrouter.ai");
    expect(endpointLabel(profile, [])).not.toBe("omlx");
  });

  it("names an inline profile's base_url host", () => {
    expect(endpointLabel({ base_url: "http://localhost:1234/v1" })).toBe("localhost:1234");
  });

  it("falls back to the neutral bucket when there is no endpoint to name", () => {
    expect(endpointLabel({})).toBe("Other endpoints");
  });
});

describe("freshThreadTitle", () => {
  it("time-stamps the placeholder so concurrent creations differ", () => {
    const a = freshThreadTitle(new Date(2026, 7, 12, 9, 5));
    const b = freshThreadTitle(new Date(2026, 7, 12, 9, 6));
    expect(a).toBe("New Thread · 09:05");
    expect(b).toBe("New Thread · 09:06");
    expect(a).not.toBe(b);
  });

  it("zero-pads hours and minutes", () => {
    expect(freshThreadTitle(new Date(2026, 7, 12, 3, 7))).toBe("New Thread · 03:07");
  });

  it("keeps the 'New Thread' prefix so the LLM-title poll recognizes the placeholder", () => {
    expect(freshThreadTitle().startsWith("New Thread")).toBe(true);
  });
});

describe("chatTimeText", () => {
  it("today's messages show just the time", () => {
    const now = new Date();
    const ts = new Date(now);
    ts.setHours(19, 33, 0, 0);
    const out = chatTimeText(ts.toISOString());
    expect(out).toMatch(/7:33 PM|19:33/);
    expect(out).not.toContain("/");
  });

  it("this year's messages show 'Aug 1 · 7:33 PM'", () => {
    // Build in local time so the ISO round-trip is offset-proof.
    const year = new Date().getFullYear();
    const local = new Date(year, 7, 1, 19, 33);
    const out = chatTimeText(local.toISOString());
    expect(out).toMatch(/Aug/);
    expect(out).toMatch(/7:33 PM|19:33/);
  });

  it("older messages show the date with the year", () => {
    const out = chatTimeText("2023-08-01T19:33:00Z");
    expect(out).toMatch(/2023/);
    expect(out).toMatch(/Aug/);
    expect(out).not.toMatch(/19:33|7:33/);
  });

  it("passes through invalid values untouched", () => {
    expect(chatTimeText("")).toBe("");
    expect(chatTimeText("not-a-date")).toBe("not-a-date");
  });
});

describe("railTimeText", () => {
  it("renders compact relative labels while the thread is fresh", () => {
    const now = Date.now();
    expect(railTimeText(new Date(now - 20_000).toISOString())).toBe("now");
    expect(railTimeText(new Date(now - 5 * 60_000).toISOString())).toBe("5m");
    expect(railTimeText(new Date(now - 3 * 3_600_000).toISOString())).toBe("3h");
    expect(railTimeText(new Date(now - 2 * 86_400_000).toISOString())).toBe("2d");
  });

  it("treats future timestamps (clock skew) as 'now'", () => {
    expect(railTimeText(new Date(Date.now() + 120_000).toISOString())).toBe("now");
  });

  it("falls back to the calendar date once the relative days get unreadable", () => {
    const d = new Date(Date.now() - 70 * 86_400_000);
    const sameYear = d.getFullYear() === new Date().getFullYear();
    const expected = d.toLocaleDateString(undefined, sameYear
      ? { month: "short", day: "numeric" }
      : { year: "numeric", month: "short", day: "numeric" });
    expect(railTimeText(d.toISOString())).toBe(expected);
  });

  it("passes empty and unparseable values through", () => {
    expect(railTimeText("")).toBe("");
    expect(railTimeText(null)).toBe("");
    expect(railTimeText("not-a-date")).toBe("not-a-date");
  });
});

describe("dateTimeText", () => {
  it("renders a mid-precision instant (month + day + time, no year)", () => {
    // Build in local time so the render is offset-proof.
    const local = new Date(2023, 7, 1, 19, 33);
    const out = dateTimeText(local.toISOString());
    expect(out).toMatch(/Aug 1/);
    expect(out).toMatch(/7:33|19:33/);
    expect(out).not.toMatch(/2023/);
  });

  it("passes empty and unparseable values through", () => {
    expect(dateTimeText("")).toBe("");
    expect(dateTimeText("not-a-date")).toBe("not-a-date");
  });
});

describe("fullInstantText", () => {
  it("carries year + date + seconds — ambiguity between years or same-minute events must be resolvable", () => {
    const local = new Date(2023, 7, 1, 19, 33, 45);
    const out = fullInstantText(local.toISOString());
    expect(out).toMatch(/2023/);
    expect(out).toMatch(/Aug/);
    expect(out).toMatch(/7:33|19:33/);
    expect(out).toMatch(/45/);
  });

  it("is deterministic and locale-stable across calls (it feeds title attributes)", () => {
    const local = new Date(2023, 7, 1, 19, 33, 45);
    const a = fullInstantText(local.getTime());
    const b = fullInstantText(local.toISOString());
    expect(a).toBe(b);
    expect(a).toMatch(/2023/);
    expect(a).toMatch(/45/);
  });

  it("passes empty and unparseable values through", () => {
    expect(fullInstantText("")).toBe("");
    expect(fullInstantText(null)).toBe("");
    expect(fullInstantText("not-a-date")).toBe("not-a-date");
  });
});

describe("durationMsText", () => {
  it("keeps millisecond precision under a second", () => {
    expect(durationMsText(820)).toBe("820ms");
    expect(durationMsText(812.6)).toBe("813ms");
  });

  it("shows one decimal to 10s, integer to a minute", () => {
    expect(durationMsText(4200)).toBe("4.2s");
    expect(durationMsText(42_000)).toBe("42s");
    expect(durationMsText(59_900)).toBe("60s");
  });

  it("delegates minute-and-up to the human scale — never a raw '2663s' log line", () => {
    expect(durationMsText(297_000)).toBe(humanDuration(297));
    expect(durationMsText(297_000)).toBe("4m 57s");
    expect(durationMsText(3_600_000)).toBe("1h 00m");
  });

  it("renders a dash for missing values (the scorecard in-flight cell)", () => {
    expect(durationMsText(null)).toBe("—");
    expect(durationMsText(undefined)).toBe("—");
  });
});

describe("formatBytes", () => {
  it("renders B/KB/MB with one decimal below 10 and integers above", () => {
    expect(formatBytes(500)).toBe("500 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(42_000)).toBe("41 KB");
    expect(formatBytes(2_400_000)).toBe("2.3 MB");
  });

  it("renders a dash for missing or nonsense sizes", () => {
    expect(formatBytes(NaN)).toBe("—");
    expect(formatBytes(-5)).toBe("—");
  });
});

describe("formatTokens (three significant digits, escalating k → M → B → T)", () => {
  it("keeps sub-1k counts raw and trims trailing zeros on k/M", () => {
    expect(formatTokens(0)).toBe("0");
    expect(formatTokens(920)).toBe("920");
    expect(formatTokens(1500)).toBe("1.5k");
    expect(formatTokens(12_400)).toBe("12.4k");
    expect(formatTokens(22_000)).toBe("22k");
    expect(formatTokens(1_000_000)).toBe("1M");
    expect(formatTokens(1_050_000)).toBe("1.05M");
  });

  it("escalates past M so fleet aggregates never read '1200M'", () => {
    expect(formatTokens(1_200_000_000)).toBe("1.2B");
    expect(formatTokens(42_500_000_000)).toBe("42.5B");
    expect(formatTokens(1_000_000_000_000)).toBe("1T");
  });
});

describe("documentTitle", () => {
  it("carries the active thread name with the app suffix", () => {
    expect(documentTitle({ title: "Monday standup" })).toBe("Monday standup — OxAgent");
  });

  it("falls back to the bare app name when nothing is selected", () => {
    expect(documentTitle(null)).toBe("OxAgent");
    expect(documentTitle({})).toBe("OxAgent");
  });
});


// Perf plan W4.1: the per-row time labels memoize — railTimeText on a minute
// bucket (the finest-grained output transition is "now" → "1m"),
// fullInstantText forever (output is time-independent). Every sidebar render
// formats one label per row; 500-row repainting must not re-run the locale
// formatting per row.
describe("time-label memoization (perf W4.1)", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("railTimeText recomputes when the minute bucket flips", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-08-01T12:00:00Z"));
    const value = new Date("2026-08-01T11:59:30Z").toISOString();
    expect(railTimeText(value)).toBe("now");
    // Same minute bucket: cached "now" — 30s later is still < 1m old.
    vi.setSystemTime(new Date("2026-08-01T12:00:20Z"));
    expect(railTimeText(value)).toBe("now");
    // Bucket flip: the wall clock crosses into the next minute (12:01), and
    // the value (70s old) reads "1m".
    vi.setSystemTime(new Date("2026-08-01T12:01:10Z"));
    expect(railTimeText(value)).toBe("1m");
  });

  it("fullInstantText returns identical output across calls and time", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-08-01T12:00:00Z"));
    const value = "2026-07-31T09:15:30Z";
    const first = fullInstantText(value);
    vi.setSystemTime(new Date("2026-08-02T18:00:00Z"));
    expect(fullInstantText(value)).toBe(first);
    // And still the honest full-precision rendering, not a stub.
    expect(first).toContain("2026");
  });
});
