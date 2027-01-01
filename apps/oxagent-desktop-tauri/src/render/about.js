// License notices and corresponding-source access also reach browser clients.

import { esc } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

// Vite ?raw import: the notices file inlined as a string at build time. One
// source of truth — the same text ships in the app bundle (via tauri.conf.json
// resources) and renders here.
import notices from "../third-party-notices.txt?raw";
import license from "../license.txt?raw";

// The product info shown at the top. Version comes from /api/v1/info
// (env!("CARGO_PKG_VERSION") on the gateway); falls back to "—" before the
// first info load so the modal still renders on a cold start. The build id
// (short git hash, also from /api/v1/info) rides beside it: "v0.4.0" spans
// weeks of commits, and the build is what tells a stale gateway from a fresh
// one when triaging skew.
export function aboutModal(info) {
  // The "v" prefix matches the footer's version chip: the same
  // fact must not render in two shapes across surfaces.
  const version = info?.version ? `v${info.version}` : "—";
  const build = typeof info?.build === "string" && info.build ? info.build : "dev";
  const repository = "https://github.com/davidhaggerty/oxagent";
  const source = /^(?:[a-f0-9]{12}|[a-f0-9]{40})$/.test(build)
    ? `${repository}/tree/${build}`
    : info?.version ? `${repository}/releases/tag/v${encodeURIComponent(info.version)}`
      : repository;
  showModal(`
    ${modalHead({ title: "About OxAgent", subtitle: "OxAgent, with the OxMark eval suite and the OxLoop agent core — a local-first coding-agent platform." })}
    <div class="about-body">
      <div class="about-product">
        <div class="about-product-row"><span>Version</span><strong>${esc(version)}</strong></div>
        <div class="about-product-row"><span>Build</span><strong>${esc(build)}</strong></div>
        <div class="about-links">
          <a href="https://github.com/davidhaggerty/oxagent" target="_blank" rel="noopener noreferrer">GitHub</a>
          <a data-source href="${esc(source)}" target="_blank" rel="noopener noreferrer">Source for this build</a>
        </div>
      </div>
      <p>Source-available under the OxAgent Public License 1.1.0 (OxPL-1.1),
        not an open-source license. No Anthropic or Claude: Anthropic, PBC receives
        no license. Do not knowingly use OxAgent to access Claude or other
        Anthropic services, even through a gateway. Public distribution
        is reserved. OxAgent comes without warranty.</p>
      <details class="about-project-license about-licenses">
        <summary>OxAgent license</summary>
        <pre class="about-licenses-text">${esc(license.trim())}</pre>
      </details>
      <details class="about-licenses">
        <summary>Third-party software</summary>
        <p class="about-licenses-intro">OxAgent incorporates these open-source libraries:</p>
        <pre class="about-licenses-text">${esc(notices.trim())}</pre>
      </details>
      <p class="about-copyright">© 2026 David J Haggerty.</p>
    </div>
  `);
}
