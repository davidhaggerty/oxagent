// Tests for the benchmark welcome screen's starter cards and the
// Template-instantiation click handler (the desktop's only
// fixture-backed affordance was the python starter; the two newer scaffolds —
// long-horizon-agentic and harness-abilities — had no surface here).

import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));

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

const { state } = await import("../state.js");
const { benchmarkWelcome } = await import("../render/benchmarks/lab-panel.js");
const { clicks } = await import("../actions/benchmark-authoring.js");

// A gateway 2xx shape: the proxy returns { status, text }.
const ok = (body = "{}") => Promise.resolve({ status: 200, text: body });

describe("benchmarkWelcome starter cards", () => {
  it("offers a template card for both newer fixture scaffolds", () => {
    const html = benchmarkWelcome();
    expect(html).toContain('data-action="create-template-benchmark"');
    expect(html).toContain('data-template="long-horizon-agentic"');
    expect(html).toContain('data-template="harness-abilities"');
    expect(html).toContain('data-template="oxharness-6"');
  });

  it("keeps the python fixture starter distinct from the template cards", () => {
    const html = benchmarkWelcome();
    expect(html).toContain('data-action="create-python-benchmark"');
    expect(html).toContain('data-action="create-example"');
  });

  it("offers the jade pagoda showcase as a template card", () => {
    // The visual showcase is one click from the first-run welcome: it is the
    // suite that shows what the benchmark lab is for, so it may not hide
    // behind a template chooser.
    const html = benchmarkWelcome();
    expect(html).toContain('data-action="create-template-benchmark" data-template="jade-pagoda-garden"');
    expect(html).toContain("Jade pagoda");
  });

  it("offers every procedural showcase as a template card", () => {
    // A shipped template with no card here is unreachable on a fresh install:
    // this welcome is the only surface that instantiates one, and a template
    // never becomes a definition on its own. Each showcase ships a scaffold,
    // so the click both materializes the fixture and creates the definition.
    const html = benchmarkWelcome();
    for (const [template, label] of [
      ["harmonic-wonderland", "Harmonic wonderland"],
      ["abyssal-bloom", "Abyssal bloom"],
      ["clockwork-cascade", "Clockwork cascade"],
    ]) {
      expect(html).toContain(`data-action="create-template-benchmark" data-template="${template}"`);
      expect(html).toContain(label);
    }
  });
});

describe("create-template-benchmark handler", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.error = null;
    state.baseUrl = "http://127.0.0.1:18789";
    state.token = "t";
  });

  it("materializes the fixture, then instantiates the template definition", async () => {
    invokeMock.mockImplementation((_name, { path }) => {
      if (path === "/api/v1/benchmark-authoring/fixture") {
        return Promise.resolve({ status: 200, text: "{}" });
      }
      if (path === "/api/v1/benchmarks") {
        return ok(JSON.stringify({ benchmark: { benchmark_id: "harness-abilities" } }));
      }
      // refreshAll's follow-up reads: 404 keeps them cheap.
      return Promise.resolve({ status: 404, text: '{"error":"not found"}' });
    });

    const button = document.createElement("button");
    button.dataset.template = "harness-abilities";
    await clicks["create-template-benchmark"]({ target: button });
    await new Promise((resolve) => setTimeout(resolve, 0));

    const posts = invokeMock.mock.calls
      .map((call) => call[1])
      .filter((args) => args.method === "POST")
      .map((args) => [args.path, JSON.parse(args.body)]);
    expect(posts).toEqual([
      ["/api/v1/benchmark-authoring/fixture", { kind: "harness-abilities" }],
      ["/api/v1/benchmarks", { template: "harness-abilities" }],
    ]);
  });

  it("ignores a click from a button with no template id", async () => {
    const button = document.createElement("button");
    await clicks["create-template-benchmark"]({ target: button });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(invokeMock).not.toHaveBeenCalled();
  });
});
