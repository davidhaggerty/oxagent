import { describe, it, expect, vi, beforeEach } from "vitest";

// Mock @tauri-apps/api/core before importing api.js
const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args) => invokeMock(...args),
}));

// Dynamic import after polyfill and mock setup
const { gateway, gatewayText, gatewayWithStatus, loadAnalyticsRuns, loadAnalyticsTab, loadCore, loadSupporting, loadProjectTree, nextBackgroundRefreshSeconds } = await import("../api.js");
const { state } = await import("../state.js");

describe("gatewayText", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
  });

  it("calls invoke with correct parameters", async () => {
    invokeMock.mockResolvedValue('{"ok":true}');
    await gatewayText("/api/v1/test");
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", {
      baseUrl: "http://localhost:18789",
      path: "/api/v1/test",
      token: "test-token",
      method: "GET",
      body: null,
    });
  });

  it("stringifies body when provided", async () => {
    invokeMock.mockResolvedValue('{"ok":true}');
    await gatewayText("/api/v1/test", {
      method: "POST",
      body: { name: "test" },
    });
    const callArgs = invokeMock.mock.calls[0][1];
    expect(callArgs.method).toBe("POST");
    expect(callArgs.body).toBe(JSON.stringify({ name: "test" }));
  });

  it("passes null body for GET requests", async () => {
    invokeMock.mockResolvedValue('{"ok":true}');
    await gatewayText("/api/v1/test");
    expect(invokeMock.mock.calls[0][1].body).toBeNull();
  });
});

describe("gateway", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
  });

  it("parses JSON response from gatewayText", async () => {
    invokeMock.mockResolvedValue('{"status":"ok","count":3}');
    const result = await gateway("/api/v1/test");
    expect(result).toEqual({ status: "ok", count: 3 });
  });

  it("returns empty object for empty response", async () => {
    invokeMock.mockResolvedValue("");
    const result = await gateway("/api/v1/test");
    expect(result).toEqual({});
  });

  it("throws on error field in response", async () => {
    invokeMock.mockResolvedValue('{"error":"Not found"}');
    await expect(gateway("/api/v1/test")).rejects.toThrow("Not found");
  });

  it("includes details array in error message", async () => {
    invokeMock.mockResolvedValue(
      '{"error":"Validation failed","details":["field_a is required","field_b is invalid"]}',
    );
    await expect(gateway("/api/v1/test")).rejects.toThrow(
      "Validation failed: field_a is required: field_b is invalid",
    );
  });

  it("includes string details in error message", async () => {
    invokeMock.mockResolvedValue(
      '{"error":"Bad request","details":"missing parameter"}',
    );
    await expect(gateway("/api/v1/test")).rejects.toThrow(
      "Bad request: missing parameter",
    );
  });

  it("handles non-array, non-string details gracefully", async () => {
    invokeMock.mockResolvedValue('{"error":"Error","details":{"nested":true}}');
    await expect(gateway("/api/v1/test")).rejects.toThrow("Error");
  });

  it("surfaces a readable error for a non-JSON response body (no raw SyntaxError)", async () => {
    // Regression: a plain-text/proxy error page made JSON.parse throw a bare
    // `SyntaxError: Unexpected token ...`. The parse is now defensive and
    // includes the status + snippet.
    invokeMock.mockResolvedValue({ status: 502, body: "Bad Gateway: upstream down" });
    await expect(gateway("/api/v1/test")).rejects.toThrow(/HTTP 502/);
  });

  it("throws on a non-2xx response whose body lacks an error key", async () => {
    // Regression: {"message": ...} non-2xx bodies were treated as success.
    invokeMock.mockResolvedValue({ status: 404, body: '{"message":"not found"}' });
    await expect(gateway("/api/v1/test")).rejects.toThrow(/HTTP 404/);
  });

  it("names the boot-race window on a bare 5xx with no detail", async () => {
    // The audit's boot-race finding: opening a session during gateway startup
    // recovery 500s once and self-heals — the generic "Request failed" wall
    // gave the operator no idea what happened or that Retry is the fix.
    invokeMock.mockResolvedValue({ status: 500, body: "" });
    await expect(gateway("/api/v1/test")).rejects.toThrow(/starting up or recovering/);
  });

  it("keeps the generic copy when a 5xx carries a detail body", async () => {
    // A real error body is the message — the startup hint would bury it.
    invokeMock.mockResolvedValue({ status: 500, body: '{"error":"db locked"}' });
    await expect(gateway("/api/v1/test")).rejects.toThrow("db locked");
  });
});

describe("gatewayWithStatus", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
  });

  it("returns the parsed body AND the HTTP status code", async () => {
    invokeMock.mockResolvedValue({ status: 202, body: '{"swarm_run_id":"run-1"}' });
    const { status, result } = await gatewayWithStatus("/swarm", { method: "POST" });
    expect(status).toBe(202);
    expect(result).toEqual({ swarm_run_id: "run-1" });
  });

  it("treats a legacy plain-string response as status 200", async () => {
    invokeMock.mockResolvedValue('{"ok":true}');
    const { status, result } = await gatewayWithStatus("/api/v1/test");
    expect(status).toBe(200);
    expect(result).toEqual({ ok: true });
  });

  it("throws on error field in the body", async () => {
    invokeMock.mockResolvedValue({ status: 409, body: '{"error":"Conflict"}' });
    await expect(gatewayWithStatus("/swarm")).rejects.toThrow("Conflict");
  });
});

describe("loadCore", () => {
  it("loads the fleet snapshot without probing every provider", async () => {
    invokeMock.mockImplementation((_, options) => {
      const path = options.path;
      if (path === "/api/v1/info") return Promise.resolve('{"model":"test"}');
      if (path === "/api/v1/fleet") return Promise.resolve('{"agents":[]}');
      if (path === "/api/v1/provider-config") return Promise.resolve('{"providers":[]}');
      if (path === "/api/v1/gateway-settings") return Promise.resolve('{}');
      if (path === "/api/v1/agent-loop-settings") return Promise.resolve('{}');
      if (path === "/api/v1/security-settings") return Promise.resolve('{"network_policy":{"enabled":false}}');
      if (path === "/api/v1/config-file") return Promise.resolve('{"path":"/tmp/config.toml","contents":"[agent]\\nmodel = \\"m\\"\\n"}');
      if (path === "/api/v1/personas") return Promise.resolve('{"personas":[]}');
      if (path === "/api/v1/sessions") return Promise.resolve('{"sessions":[]}');
      return Promise.reject(new Error(`unexpected path: ${path}`));
    });
    await loadCore();
    expect(invokeMock.mock.calls.map(([, options]) => options.path)).toContain("/api/v1/fleet");
    expect(invokeMock.mock.calls.map(([, options]) => options.path)).not.toContain("/api/v1/fleet?refresh=1");
  });
});

describe("loadSupporting benchmark isolation", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
    state.benchmarkResults = { benchmarks: [], runs: [] };
    state.benchmarkAuthoring = null;
    state.benchmarksError = null;
    state.skills = [];
    state.skillsError = null;
  });

  it("surfaces a benchmark-results failure in benchmarksError instead of rejecting", async () => {
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd === "gateway_request" && args.path === "/api/v1/benchmark-results?limit=20") {
        return Promise.reject(new Error("gateway unreachable"));
      }
      return Promise.resolve(JSON.stringify({ ok: true, skills: [], benchmarks: [], runs: [] }));
    });
    // The whole load must NOT reject — refreshAll depends on it — and the
    // initial data must stay put so the lab can show its error state.
    await expect(loadSupporting()).resolves.toBeUndefined();
    expect(state.benchmarksError).toContain("gateway unreachable");
    expect(state.benchmarkResults).toEqual({ benchmarks: [], runs: [] });
    expect(state.skillsError).toBeNull();
  });

  it("clears benchmarksError on a successful reload", async () => {
    invokeMock.mockImplementation(() =>
      Promise.resolve(JSON.stringify({ ok: true, skills: [{ name: "s1" }], benchmarks: [{ benchmark_id: "b1" }], runs: [] }))
    );
    state.benchmarksError = "stale failure";
    await loadSupporting();
    expect(state.benchmarksError).toBeNull();
    expect(state.benchmarkResults.benchmarks[0].benchmark_id).toBe("b1");
  });

  it("normalizes the wire has_runs array into a Set for definitionHasRuns", async () => {
    // The server can only send an array; the selector `.has`es a Set. The fold
    // is where the shape converts — a raw array left in state would make
    // definitionHasRuns throw (`.has` is not a function) instead of locking.
    invokeMock.mockImplementation(() =>
      Promise.resolve(JSON.stringify({
        ok: true,
        skills: [],
        benchmarks: [{ benchmark_id: "b1" }],
        runs: [],
        has_runs: ["b1", "old-suite"],
      }))
    );
    await loadSupporting();
    expect(state.benchmarkResults.has_runs).toBeInstanceOf(Set);
    expect(state.benchmarkResults.has_runs.has("old-suite")).toBe(true);
  });

  it("leaves has_runs unset when the payload omits it (older gateway)", async () => {
    invokeMock.mockImplementation(() =>
      Promise.resolve(JSON.stringify({ ok: true, skills: [], benchmarks: [], runs: [] }))
    );
    await loadSupporting();
    expect(state.benchmarkResults.has_runs).toBeUndefined();
  });
});

describe("gateway 401 self-heal", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "stale-token";
  });

  it("re-reads the shell token once on a 401 and retries with it", async () => {
    invokeMock
      .mockResolvedValueOnce({ status: 401, body: '{"error":"Invalid API key"}' })
      .mockImplementation((cmd) => {
        if (cmd === "gateway_auth_token") return Promise.resolve("fresh-token");
        return Promise.resolve({ status: 200, body: '{"ok":true}' });
      });
    const { result, status } = await gatewayWithStatus("/api/v1/sessions");
    expect(status).toBe(200);
    expect(result).toEqual({ ok: true });
    expect(state.token).toBe("fresh-token");
    const retryArgs = invokeMock.mock.calls[2][1];
    expect(retryArgs.token).toBe("fresh-token");
  });

  it("surfaces the error when the refreshed token is also rejected — no retry loop", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "gateway_auth_token") return Promise.resolve("still-wrong");
      return Promise.resolve({ status: 401, body: '{"error":"Invalid API key"}' });
    });
    // `gateway` throws on the error body; the retry itself happens inside
    // `gatewayText`, so exactly two gateway_request calls prove one self-heal.
    await expect(gateway("/api/v1/sessions")).rejects.toThrow(/Invalid API key/);
    expect(state.token).toBe("still-wrong");
    const gatewayCalls = invokeMock.mock.calls.filter(([c]) => c === "gateway_request").length;
    expect(gatewayCalls).toBe(2);
  });

  it("does not self-heal on non-401 failures", async () => {
    invokeMock.mockResolvedValue({ status: 500, body: '{"error":"boom"}' });
    await expect(gateway("/api/v1/x")).rejects.toThrow(/boom/);
    expect(state.token).toBe("stale-token");
    const gatewayCalls = invokeMock.mock.calls.filter(([c]) => c === "gateway_request").length;
    expect(gatewayCalls).toBe(1);
  });
});

describe("nextBackgroundRefreshSeconds — active runs keep the loop fast", () => {
  // After a mid-stream reload the completing answer only arrived with the
  // next idle refresh (up to 60s) — the audit's A6.1 "no lie, just lag".
  // While any run is active the loop tightens to 3s; idle keeps the operator
  // interval.
  const cases = [
    [{}, {}, 60, "idle default"],
    [{ background_refresh_seconds: 30 }, {}, 30, "idle configured"],
    [{}, { oxloop: { run_id: "r" } }, 3, "active gateway run"],
    [{}, { streaming: { sessionId: "s" } }, 3, "client stream"],
    [{}, { swarm: { status: "running" } }, 3, "swarm running"],
    [{}, { swarm: { status: "launching" } }, 3, "swarm launching"],
    [{}, { router: { status: "streaming" } }, 3, "router streaming"],
    [{}, { swarm: { status: "done" } }, 60, "finished swarm does not hold the fast tick"],
  ];
  for (const [settings, runs, expected, name] of cases) {
    it(`${name} → ${expected}s`, () => {
      expect(nextBackgroundRefreshSeconds(settings, runs)).toBe(expected);
    });
  }

  // The rail's `running` badge renders from the sessions list, so a run live
  // on a NON-selected thread must hold the fast tick too — the idle cadence
  // kept a healthy background run badge-less for up to a minute (field
  // finding F1, the cacti_game goal run).
  it("a run active on any non-selected thread holds the fast tick", () => {
    const sessions = [{ session_id: "other", active: true }];
    expect(nextBackgroundRefreshSeconds({}, {}, sessions)).toBe(3);
  });

  it("a sessions list with nothing active keeps the idle interval", () => {
    const sessions = [{ session_id: "s1", active: false }, { session_id: "s2" }];
    expect(nextBackgroundRefreshSeconds({}, {}, sessions)).toBe(60);
  });

  it("never goes below the 5s clamp on an idle misconfiguration", () => {
    expect(nextBackgroundRefreshSeconds({ background_refresh_seconds: 1 }, {})).toBe(5);
  });

  it("an active run still respects the server minimum", () => {
    expect(nextBackgroundRefreshSeconds({}, { oxloop: { run_id: "r" } })).toBe(3);
  });
});

describe("loadAnalyticsTab", () => {
  const quietRunsPage = () => ({ runs: [], offset: 0, limit: 50, hasMore: true, loading: false, error: null });
  const pathsCalled = () => invokeMock.mock.calls.map((call) => call[1].path);

  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
    state.analyticsTab = "usage";
    state.analyticsRefreshedAt = null;
    state.usageStats = null;
    state.usageStatsError = null;
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.benchmarkAnalytics = null;
    state.analyticsError = null;
    state.analyticsRunsPage = quietRunsPage();
  });

  it("fetches the usage tab's own payloads and stamps the read", async () => {
    await loadAnalyticsTab();
    const paths = pathsCalled();
    expect(paths).toContain("/api/v1/usage-stats");
    expect(paths).toContain("/api/v1/agent-analytics");
    // The benchmark dashboard is not on this tab, so it is not paid for.
    expect(paths).not.toContain("/api/v1/benchmark-analytics");
    expect(state.analyticsRefreshedAt).toBeGreaterThan(0);
  });

  it("re-fetches on refresh even when the data is already in state", async () => {
    state.usageStats = { interactive: {}, benchmark: {} };
    state.agentAnalytics = { run_count: 1 };
    await loadAnalyticsTab();
    expect(pathsCalled()).toHaveLength(0);

    await loadAnalyticsTab({ refresh: true });
    expect(pathsCalled()).toEqual(expect.arrayContaining(["/api/v1/usage-stats", "/api/v1/agent-analytics"]));
  });

  it("loads the usage rollup on the benchmarks tab — that tab draws its spend half", async () => {
    // Regression: the rollup fetch sat in the usage branch, so Benchmark spend
    // sat on "Loading usage stats…" until the other tab had been opened.
    state.analyticsTab = "benchmarks";
    await loadAnalyticsTab();
    const paths = pathsCalled();
    expect(paths).toContain("/api/v1/usage-stats");
    expect(paths).toContain("/api/v1/benchmark-analytics");
    expect(paths.some((path) => path.startsWith("/api/v1/benchmark-runs"))).toBe(true);
    expect(paths).not.toContain("/api/v1/agent-analytics");
  });

  it("clears a sticky error on refresh so a recovered panel drops its retry card", async () => {
    // Only the usage rollup has a failure pending; the run-telemetry payload is
    // already in hand, so it must not be re-fetched by either call.
    state.agentAnalytics = { run_count: 1 };
    state.usageStatsError = "gateway down";
    await loadAnalyticsTab();
    // No refresh: the failure stays put until the operator presses Retry.
    expect(pathsCalled()).toHaveLength(0);
    expect(state.usageStatsError).toBe("gateway down");

    await loadAnalyticsTab({ refresh: true });
    expect(state.usageStatsError).toBeNull();
  });
});

describe("loadAnalyticsRuns — explorer pagination", () => {
  const TOTAL_RUNS = 55;
  const rows = (offset, count) =>
    Array.from({ length: count }, (_, i) => ({ run_id: `run-${offset + i}` }));
  const requestedOffsets = () => invokeMock.mock.calls
    .filter((c) => c[1].path.startsWith("/api/v1/benchmark-runs"))
    .map((c) => Number(new URL(c[1].path, "http://localhost").searchParams.get("offset")));

  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 20, hasMore: true, loading: false, error: null };
    invokeMock.mockImplementation((_cmd, args) => {
      const params = new URL(args.path, "http://localhost").searchParams;
      const offset = Number(params.get("offset"));
      const limit = Number(params.get("limit"));
      const count = Math.max(0, Math.min(limit, TOTAL_RUNS - offset));
      return Promise.resolve(JSON.stringify({ runs: rows(offset, count) }));
    });
  });

  it("walks consecutive non-overlapping offsets 0, 20, 40 across three pages", async () => {
    await loadAnalyticsRuns();
    await loadAnalyticsRuns({ append: true });
    await loadAnalyticsRuns({ append: true });
    expect(requestedOffsets()).toEqual([0, 20, 40]);
    expect(state.analyticsRunsPage.runs.map((r) => r.run_id))
      .toEqual(Array.from({ length: TOTAL_RUNS }, (_, i) => `run-${i}`));
    expect(state.analyticsRunsPage.offset).toBe(40);
    expect(state.analyticsRunsPage.nextOffset).toBe(TOTAL_RUNS);
    expect(state.analyticsRunsPage.hasMore).toBe(false);
  });

  it("a short page mid-walk continues from its last row, not offset + limit", async () => {
    // Page 2 served only 5 of the 20 requested rows; the explorer re-arms
    // Load more when the next read shows more data. The next append resumes
    // at 25 — the accumulated-length math would jump to 40 and rows 25-39
    // would never render.
    invokeMock.mockImplementation((_cmd, args) => {
      const params = new URL(args.path, "http://localhost").searchParams;
      const offset = Number(params.get("offset"));
      const limit = Number(params.get("limit"));
      const count = offset === 20 ? 5 : Math.min(limit, 100 - offset);
      return Promise.resolve(JSON.stringify({ runs: rows(offset, count) }));
    });
    await loadAnalyticsRuns();
    await loadAnalyticsRuns({ append: true });
    expect(requestedOffsets()).toEqual([0, 20]);
    expect(state.analyticsRunsPage.nextOffset).toBe(25);
    state.analyticsRunsPage.hasMore = true;
    await loadAnalyticsRuns({ append: true });
    expect(requestedOffsets()).toEqual([0, 20, 25]);
    expect(state.analyticsRunsPage.runs.map((r) => r.run_id))
      .toEqual(Array.from({ length: 45 }, (_, i) => `run-${i}`));
  });

  it("a refresh landing mid-append discards the stale deep page", async () => {
    await loadAnalyticsRuns();
    let release;
    invokeMock.mockImplementationOnce(() =>
      new Promise((resolve) => { release = resolve; }).then(() => JSON.stringify({ runs: rows(20, 20) })));
    const appending = loadAnalyticsRuns({ append: true });
    const refreshing = loadAnalyticsRuns();
    await refreshing;
    expect(state.analyticsRunsPage.runs).toHaveLength(20);
    release();
    await appending;
    // The stale page-2 rows are dropped: a refresh is a read of "what has run
    // since I looked", and stitching pre-refresh deep rows onto page one can
    // duplicate rows that shifted.
    expect(state.analyticsRunsPage.runs.map((r) => r.run_id)).toEqual(rows(0, 20).map((r) => r.run_id));
    expect(state.analyticsRunsPage.offset).toBe(0);
    expect(state.analyticsRunsPage.nextOffset).toBe(20);
    expect(state.analyticsRunsPage.error).toBeNull();
    expect(state.analyticsRunsPage.loading).toBe(false);
  });

  it("an append while another append is in flight is swallowed, not duplicated", async () => {
    await loadAnalyticsRuns();
    let release;
    invokeMock.mockImplementationOnce(() =>
      new Promise((resolve) => { release = resolve; }).then(() => JSON.stringify({ runs: rows(20, 20) })));
    const first = loadAnalyticsRuns({ append: true });
    const callsBefore = invokeMock.mock.calls.length;
    await loadAnalyticsRuns({ append: true });
    expect(invokeMock.mock.calls.length).toBe(callsBefore);
    release();
    await first;
    expect(state.analyticsRunsPage.runs.map((r) => r.run_id))
      .toEqual([...rows(0, 20), ...rows(20, 20)].map((r) => r.run_id));
  });
});

describe("loadProjectTree — expanded-dir children sweep", () => {
  const treePaths = () => invokeMock.mock.calls
    .map((c) => c[1].path)
    .filter((p) => p.includes("/project/tree"));

  beforeEach(() => {
    invokeMock.mockReset();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
    state.selectedSessionId = "sess-1";
    state.explorerExpanded = new Set();
    state.projectTreeChildren = {};
    state.projectTree = null;
    state.projectTreeLoading = false;
    state.projectTreeError = null;
  });

  it("fetches children for an already-expanded directory the fresh tree covers", async () => {
    // The expanded set survives refresh / reload / session switch while the
    // children cache does not — the fresh tree load must attach a fetch to
    // every expanded directory, or the dir sits on its Loading… placeholder.
    state.explorerExpanded = new Set(["src"]);
    invokeMock.mockImplementation((_cmd, args) => {
      const dir = new URLSearchParams(args.path.split("?")[1] || "").get("path");
      return Promise.resolve(JSON.stringify(dir === "src"
        ? { entries: [{ name: "lib.rs", path: "src/lib.rs", kind: "file" }] }
        : { entries: [{ name: "src", path: "src", kind: "dir" }] }));
    });
    await loadProjectTree();
    await vi.waitFor(() => expect(state.projectTreeChildren.src).toBeTruthy());
    expect(state.projectTreeChildren.src).toEqual([
      { name: "lib.rs", path: "src/lib.rs", kind: "file" },
    ]);
  });

  it("does not refetch a directory the children cache already holds", async () => {
    state.explorerExpanded = new Set(["src"]);
    const cached = [{ name: "cached.rs", path: "src/cached.rs", kind: "file" }];
    state.projectTreeChildren.src = cached;
    invokeMock.mockImplementation((_cmd, args) => {
      const dir = new URLSearchParams(args.path.split("?")[1] || "").get("path");
      return Promise.resolve(JSON.stringify(
        dir === "src"
          ? { entries: [{ name: "fresh.rs", path: "src/fresh.rs", kind: "file" }] }
          : { entries: [{ name: "src", path: "src", kind: "dir" }] },
      ));
    });
    await loadProjectTree();
    await new Promise((r) => setTimeout(r, 0));
    expect(state.projectTreeChildren.src).toBe(cached);
    expect(treePaths()).toHaveLength(1);
  });

  it("reaches nested expanded dirs through the freshly fetched children", async () => {
    state.explorerExpanded = new Set(["src", "src/deep"]);
    invokeMock.mockImplementation((_cmd, args) => {
      const dir = new URLSearchParams(args.path.split("?")[1] || "").get("path");
      if (dir === "src") {
        return Promise.resolve(JSON.stringify({ entries: [
          { name: "lib.rs", path: "src/lib.rs", kind: "file" },
          { name: "deep", path: "src/deep", kind: "dir" },
        ] }));
      }
      if (dir === "src/deep") {
        return Promise.resolve(JSON.stringify({ entries: [
          { name: "util.rs", path: "src/deep/util.rs", kind: "file" },
        ] }));
      }
      return Promise.resolve(JSON.stringify({ entries: [{ name: "src", path: "src", kind: "dir" }] }));
    });
    await loadProjectTree();
    await vi.waitFor(() => expect(state.projectTreeChildren["src/deep"]).toBeTruthy());
    expect(state.projectTreeChildren["src/deep"]).toEqual([
      { name: "util.rs", path: "src/deep/util.rs", kind: "file" },
    ]);
  });

  it("leaves collapsed directories unloaded", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      entries: [{ name: "src", path: "src", kind: "dir" }],
    }));
    await loadProjectTree();
    await new Promise((r) => setTimeout(r, 0));
    expect(state.projectTreeChildren).toEqual({});
    expect(treePaths()).toHaveLength(1);
  });
});
