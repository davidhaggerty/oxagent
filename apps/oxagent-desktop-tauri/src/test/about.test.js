import { describe, it, expect, beforeEach } from "vitest";

// Shell skeleton so state.js's top-level element bindings resolve before the
// module-level imports run (matches the other test files).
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

const { aboutModal } = await import("../render/about.js");

describe("aboutModal — product info + license disclosure", () => {
  beforeEach(() => {
    document.getElementById("modalContent").innerHTML = "";
    document.getElementById("modal").close();
  });

  it("shows the product name, tagline, and version from /api/v1/info", () => {
    aboutModal({ version: "0.3.14" });
    const sheet = document.getElementById("modalContent").querySelector(".modal-sheet");
    expect(sheet).not.toBeNull();
    expect(sheet.querySelector("h2").textContent).toBe("About OxAgent");
    expect(sheet.querySelector(".subtitle").textContent).toContain("local-first coding-agent platform");
    // Version renders from the info payload.
    // One version shape everywhere: the "v" prefix matches the
    // footer's chip.
    expect(sheet.querySelector(".about-product-row strong").textContent).toBe("v0.3.14");
  });

  it("falls back to — when no version is available (cold start)", () => {
    aboutModal(undefined);
    const sheet = document.getElementById("modalContent").querySelector(".modal-sheet");
    expect(sheet.querySelector(".about-product-row strong").textContent).toBe("—");
  });

  it("includes the third-party license disclosure, collapsed by default", () => {
    aboutModal({ version: "0.3.14" });
    const details = document.getElementById("modalContent")
      .querySelector(".about-licenses:not(.about-project-license)");
    expect(details).not.toBeNull();
    // Collapsed by default — not in the user's face.
    expect(details.hasAttribute("open")).toBe(false);
    expect(details.querySelector("summary").textContent).toContain("Third-party");
  });

  it("the disclosure body contains the Chart.js and morphdom MIT notices", () => {
    aboutModal({ version: "0.3.14" });
    const text = document.getElementById("modalContent")
      .querySelector(".about-licenses:not(.about-project-license) pre").textContent;
    // Both vendored libraries are named.
    expect(text).toContain("Chart.js");
    expect(text).toContain("morphdom");
    // And both carry the MIT permission notice (the load-bearing compliance bit).
    expect(text).toContain("Permission is hereby granted, free of charge");
    expect(text).toContain("all copies or substantial portions of the Software");
  });

  it("carries the copyright line", () => {
    aboutModal({ version: "0.3.14" });
    const sheet = document.getElementById("modalContent").querySelector(".modal-sheet");
    expect(sheet.querySelector(".about-copyright").textContent).toContain("Haggerty");
  });

  it("offers exact-build source and the OxPL license with a warranty notice", () => {
    aboutModal({ version: "0.4.171", build: "543e3ac81829" });
    const body = document.getElementById("modalContent");
    expect(body.querySelector("a[data-source]").href)
      .toBe("https://github.com/davidhaggerty/oxagent/tree/543e3ac81829");
    expect(body.textContent).toContain("OxPL-1.1");
    expect(body.textContent).toContain("OxAgent Public License 1.1.0");
    expect(body.textContent).toContain("No Anthropic or Claude: Anthropic, PBC");
    expect(body.textContent).toContain("Permitted Purposes");
    expect(body.textContent).toContain("Violations");
    expect(body.textContent).toContain("Versions");
    expect(body.querySelector(".about-project-license pre").textContent)
      .toContain("ClaudeBot");
    const license = body.querySelector(".about-project-license pre").textContent;
    expect(license).toContain("route requests to, or otherwise interact with Claude");
    expect(license).toContain("Protocol and provider independence");
    expect(license).not.toContain("You may access Claude");
    expect(body.textContent).toContain("without");
    expect(body.querySelector(".about-project-license pre").textContent)
      .toContain("OxAgent Public License");
  });

  it("offers release source when the build id is not a commit", () => {
    aboutModal({ version: "0.4.171", build: "1777777777" });
    expect(document.querySelector("a[data-source]").href)
      .toBe("https://github.com/davidhaggerty/oxagent/releases/tag/v0.4.171");
  });
});
