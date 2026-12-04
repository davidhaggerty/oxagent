import { describe, it, expect, beforeEach } from "vitest";

const { esc, lines, dateText, statusClass, scoreBand, slug, isUuid, storedJson, failureClass, failureLabel, isPendingReview, pendingReviewCount, agentUsable, projectGroupLabel, state } = await import("../state.js");

describe("gateway token bootstrap", () => {
  it("starts empty — no baked-in default secret", () => {
    // The real token is resolved at boot via `gateway_auth_token` from the
    // Rust shell (or the localStorage drill override). An empty start means
    // an unbootstrapped app fails requests with a visible auth error
    // instead of silently authenticating with a known constant.
    expect(state.token).toBe("");
  });
});

describe("esc", () => {
  // Use fromCharCode to avoid editor entity-encoding issues
  const LT = String.fromCharCode(60); // <
  const GT = String.fromCharCode(62); // >
  const AMP = String.fromCharCode(38); // &
  const QUOT = String.fromCharCode(34); // "

  it("escapes angle brackets", () => {
    expect(esc(LT + "script" + GT)).toBe(AMP + "lt;" + "script" + AMP + "gt;");
  });

  it("escapes ampersand", () => {
    expect(esc("a" + AMP + "b")).toBe("a" + AMP + "amp;b");
  });

  it("escapes double quotes", () => {
    expect(esc("a" + QUOT + "b")).toBe("a" + AMP + "quot;b");
  });

  it("returns empty string for null/undefined", () => {
    expect(esc(null)).toBe("");
    expect(esc(undefined)).toBe("");
  });

  it("passes through plain text", () => {
    expect(esc("hello")).toBe("hello");
  });

  it("converts non-strings to string", () => {
    expect(esc(42)).toBe("42");
  });
});

describe("lines", () => {
  it("splits multiline string into trimmed parts", () => {
    expect(lines("a\nb\nc")).toEqual(["a", "b", "c"]);
  });

  it("trims whitespace from each line", () => {
    expect(lines("  a  \n  b  ")).toEqual(["a", "b"]);
  });

  it("filters empty lines", () => {
    expect(lines("a\n\n\nb")).toEqual(["a", "b"]);
  });

  it("returns empty array for empty input", () => {
    expect(lines("")).toEqual([]);
    expect(lines(null)).toEqual([]);
  });
});

describe("dateText", () => {
  it("returns empty string for falsy value", () => {
    expect(dateText(null)).toBe("");
    expect(dateText("")).toBe("");
    expect(dateText(undefined)).toBe("");
  });

  it("returns input when not a valid date", () => {
    expect(dateText("not-a-date")).toBe("not-a-date");
  });

  it("returns formatted string for valid ISO date", () => {
    // Locale-formatted output varies by runner, so we assert the function did
    // real work: it parsed the date and produced a different, non-empty string
    // that carries the day number (not just the raw ISO input echoed back).
    const result = dateText("2025-06-14T12:00:00Z");
    expect(result).not.toBe("");
    expect(result).not.toBe("2025-06-14T12:00:00Z");
    expect(result).toContain("14");
  });

  it("returns compact date for compact=true", () => {
    // Compact mode drops the time component — the result should contain the
    // day but not the time-of-day digits, and be shorter than the full form.
    const result = dateText("2025-06-14T12:00:00Z", true);
    expect(result).toContain("14");
    expect(result.length).toBeLessThan(dateText("2025-06-14T12:00:00Z").length);
  });
});

describe("statusClass", () => {
  it("returns 'good' for success statuses", () => {
    expect(statusClass("passed")).toBe("good");
    expect(statusClass("succeeded")).toBe("good");
    expect(statusClass("healthy")).toBe("good");
    expect(statusClass("ok")).toBe("good");
    expect(statusClass("ready")).toBe("good");
  });

  it("treats completion statuses as neutral (quality is shown via scoreBand)", () => {
    // complete/partial/completed describe completion, not quality — coloring
    // them 'good' would paint a 0%-score complete run green. The score band
    // drives quality coloring instead.
    expect(statusClass("complete")).toBe("");
    expect(statusClass("partial")).toBe("");
    expect(statusClass("completed")).toBe("");
  });

  it("returns 'bad' for failure statuses", () => {
    expect(statusClass("failed")).toBe("bad");
    expect(statusClass("blocked")).toBe("bad");
    expect(statusClass("error")).toBe("bad");
    expect(statusClass("canceled")).toBe("bad");
    expect(statusClass("cancelled")).toBe("bad");
  });

  it("returns 'live' for in-progress statuses", () => {
    expect(statusClass("running")).toBe("live");
    expect(statusClass("queued")).toBe("live");
    expect(statusClass("awaiting_approval")).toBe("live");
    expect(statusClass("active")).toBe("live");
  });

  it("returns empty string for unknown status", () => {
    expect(statusClass("unknown")).toBe("");
    expect(statusClass("")).toBe("");
    expect(statusClass(null)).toBe("");
  });

  it("is case insensitive", () => {
    expect(statusClass("PASSED")).toBe("good");
    expect(statusClass("FAILED")).toBe("bad");
    expect(statusClass("RUNNING")).toBe("live");
  });
});

describe("scoreBand", () => {
  // Mirrors the CLI's score_color (crates/cli/src/style.rs): green ≥ 0.8,
  // amber ≥ 0.5, red below. 'partial' is a status bucket, not a quality
  // signal — the band is derived from the score, so a 90% partial run reads
  // green and a 30% partial reads red.
  it("returns 'good' for scores at or above 0.8", () => {
    expect(scoreBand(1.0)).toBe("good");
    expect(scoreBand(0.8)).toBe("good");
    expect(scoreBand(0.95)).toBe("good");
  });

  it("returns 'warn' for scores in [0.5, 0.8)", () => {
    expect(scoreBand(0.5)).toBe("warn");
    expect(scoreBand(0.79)).toBe("warn");
  });

  it("returns 'bad' for scores below 0.5", () => {
    expect(scoreBand(0.0)).toBe("bad");
    expect(scoreBand(0.49)).toBe("bad");
  });

  it("treats null/undefined/non-numeric as the worst band", () => {
    expect(scoreBand(null)).toBe("bad");
    expect(scoreBand(undefined)).toBe("bad");
    expect(scoreBand("nonsense")).toBe("bad");
  });
});

describe("failureClass", () => {
  it("returns empty string for passed tasks or missing input", () => {
    expect(failureClass({ passed: true })).toBe("");
    expect(failureClass({ passed: true, failure_category: "timeout" })).toBe("");
    expect(failureClass(null)).toBe("");
    expect(failureClass(undefined)).toBe("");
  });

  it("returns 'warn' only for timeout category", () => {
    expect(failureClass({ passed: false, failure_category: "timeout" })).toBe("warn");
    expect(failureClass({ passed: false, failure_category: "TIMEOUT" })).toBe("warn");
  });

  it("returns 'bad' for error, mismatch, and missing categories", () => {
    expect(failureClass({ passed: false, failure_category: "error" })).toBe("bad");
    expect(failureClass({ passed: false, failure_category: "mismatch" })).toBe("bad");
    expect(failureClass({ passed: false, failure_category: null })).toBe("bad");
    expect(failureClass({ passed: false })).toBe("bad");
  });
});

describe("failureLabel", () => {
  it("labels passed tasks as PASS", () => {
    expect(failureLabel({ passed: true })).toBe("PASS");
  });

  it("labels failures by category", () => {
    expect(failureLabel({ passed: false, failure_category: "timeout" })).toBe("TIMEOUT");
    expect(failureLabel({ passed: false, failure_category: "error" })).toBe("ERROR");
    expect(failureLabel({ passed: false, failure_category: "mismatch" })).toBe("FAIL");
    expect(failureLabel({ passed: false, failure_category: null })).toBe("FAIL");
  });

  it("defaults missing input to FAIL", () => {
    expect(failureLabel(null)).toBe("FAIL");
  });

  it("labels a pending human-review cell REVIEW, not FAIL", () => {
    // A human-review cell executed fine — no verdict exists to color it red.
    expect(failureLabel({ passed: false, review_state: "pending" })).toBe("REVIEW");
    expect(failureClass({ passed: false, review_state: "pending" })).toBe("review");
  });

  it("a decided review cell keeps its verdict label", () => {
    expect(failureLabel({ passed: true, review_state: "pass" })).toBe("PASS");
    expect(failureLabel({ passed: false, review_state: "fail" })).toBe("FAIL");
    expect(failureClass({ passed: false, review_state: "fail" })).toBe("bad");
  });
});

describe("human-review pending selectors", () => {
  it("isPendingReview keys on review_state pending only", () => {
    expect(isPendingReview({ review_state: "pending" })).toBe(true);
    expect(isPendingReview({ review_state: "pass" })).toBe(false);
    expect(isPendingReview({ review_state: "fail" })).toBe(false);
    expect(isPendingReview({})).toBe(false);
    expect(isPendingReview(null)).toBe(false);
  });

  it("pendingReviewCount counts only cells awaiting a verdict", () => {
    const run = { task_runs: [
      { passed: true },
      { review_state: "pending" },
      { review_state: "pass", passed: true },
      { review_state: "pending" },
    ] };
    expect(pendingReviewCount(run)).toBe(2);
    expect(pendingReviewCount({ task_runs: [] })).toBe(0);
    expect(pendingReviewCount({})).toBe(0);
    expect(pendingReviewCount(null)).toBe(0);
  });
});

describe("slug", () => {
  it("converts to lowercase with hyphens", () => {
    expect(slug("My Benchmark Name")).toBe("my-benchmark-name");
  });

  it("replaces non-alphanumeric with hyphens", () => {
    expect(slug("foo_bar/baz")).toBe("foo-bar-baz");
  });

  it("trims leading/trailing hyphens", () => {
    expect(slug("--test--")).toBe("test");
  });

  it("returns empty for empty input", () => {
    expect(slug("")).toBe("");
    expect(slug(null)).toBe("");
  });
});

describe("isUuid", () => {
  it("accepts a canonical lowercase UUIDv4", () => {
    expect(isUuid("550e8400-e29b-41d4-a716-446655440000")).toBe(true);
  });

  it("rejects a path-traversal payload", () => {
    expect(isUuid("../..%2Fsessions%2Fvictim")).toBe(false);
  });

  it("rejects values with slashes, dots, or query fragments", () => {
    expect(isUuid("550e8400/e29b/41d4/a716/446655440000")).toBe(false);
    expect(isUuid("../../etc/passwd")).toBe(false);
    expect(isUuid("550e8400-e29b-41d4-a716-446655440000?x=1")).toBe(false);
    expect(isUuid("550e8400-e29b-41d4-a716-446655440000#frag")).toBe(false);
  });

  it("rejects non-strings and empty input", () => {
    expect(isUuid(null)).toBe(false);
    expect(isUuid(undefined)).toBe(false);
    expect(isUuid(12345)).toBe(false);
    expect(isUuid("")).toBe(false);
  });

  it("rejects uppercase and malformed lengths", () => {
    expect(isUuid("550E8400-E29B-41D4-A716-446655440000")).toBe(false);
    expect(isUuid("550e8400-e29b-41d4-a716")).toBe(false);
  });
});

describe("storedJson", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("returns parsed value from localStorage", () => {
    localStorage.setItem("test.key", JSON.stringify({ a: 1 }));
    expect(storedJson("test.key", {})).toEqual({ a: 1 });
  });

  it("returns fallback when key missing", () => {
    expect(storedJson("missing.key", { default: true })).toEqual({ default: true });
  });

  it("returns fallback when JSON is invalid", () => {
    localStorage.setItem("broken.key", "not json{{");
    expect(storedJson("broken.key", { fallback: true })).toEqual({ fallback: true });
  });

  it("removes broken key from localStorage", () => {
    localStorage.setItem("broken.key2", "not json{{");
    storedJson("broken.key2", {});
    expect(localStorage.getItem("broken.key2")).toBeNull();
  });
});

describe("agentUsable", () => {
  // The predicate composes metadata-only signals so it never depends on
  // resolving an OS keychain secret — the contract that keeps the 60s fleet
  // poll from re-surfacing password prompts.

  it("is false for null/undefined", () => {
    expect(agentUsable(null)).toBe(false);
    expect(agentUsable(undefined)).toBe(false);
  });

  it("counts a reachable agent as usable", () => {
    expect(agentUsable({ healthy: true })).toBe(true);
    expect(agentUsable({ status: "healthy" })).toBe(true);
    expect(agentUsable({ status: "READY" })).toBe(true);
  });

  it("counts a local provider as usable even when the probe failed", () => {
    expect(agentUsable({ healthy: false, provider_type: "local" })).toBe(true);
    expect(agentUsable({ healthy: false, base_url: "http://localhost:1234/v1" })).toBe(true);
    expect(agentUsable({ healthy: false, base_url: "http://127.0.0.1:11434/v1" })).toBe(true);
  });

  it("counts a cloud provider with a configured key as usable despite a 401 probe", () => {
    expect(
      agentUsable({ healthy: false, provider_type: "cloud", auth_configured: true }),
    ).toBe(true);
  });

  it("is false for a cloud provider that is down with no key configured", () => {
    expect(
      agentUsable({ healthy: false, provider_type: "cloud", auth_configured: false }),
    ).toBe(false);
  });
});

describe("projectGroupLabel", () => {
  // Used as the group heading when the thread sidebar is in "project" mode.
  // Sessions with no explicit root (the auto-derived default) land under
  // "Unsorted"; otherwise the last path segment is the label.

  it("returns 'Unsorted' for null/undefined/empty", () => {
    expect(projectGroupLabel(null)).toBe("Unsorted");
    expect(projectGroupLabel(undefined)).toBe("Unsorted");
    expect(projectGroupLabel("")).toBe("Unsorted");
    expect(projectGroupLabel("   ")).toBe("Unsorted");
  });

  it("returns the last path segment for absolute paths", () => {
    expect(projectGroupLabel("/Users/me/code/notes_app")).toBe("notes_app");
    expect(projectGroupLabel("/home/projects/oxagent")).toBe("oxagent");
  });

  it("handles Windows-style backslash paths", () => {
    expect(projectGroupLabel("C:\\Users\\me\\code\\repo")).toBe("repo");
  });

  it("falls back to the raw path when there are no separators", () => {
    expect(projectGroupLabel("bare-name")).toBe("bare-name");
  });
});
