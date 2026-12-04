// Shared scaffolding for the benchmark drill-in views (scorecard, definition,
// comparison). Each view renders the same shape — error banner, a header with a
// title + meta + a back button + optional controls, a provider strip, and a
// scrollable body — so the repetition is extracted here. Each view keeps its own
// unique content (the body HTML); this module owns only the chrome.

import { chat, backLabel } from "../../state.js";
import { renderErrorBanner, patch } from "../_internal.js";

/// Inline "no longer available" notice for a drill-in view whose subject was
/// deleted or didn't load. Renders in place (via the subpage shell) with a back
/// button rather than silently toasting and dumping the user back into chat —
/// a silent pane swap with no inline explanation of what happened is
/// disorienting.
export function notAvailableSubpage(message, stripTitle = "Not available") {
  benchmarkSubpage({
    title: "Not available",
    stripTitle,
    body: `<div class="empty"><p>${message}</p></div>`,
  });
}

/// Render a benchmark subpage into the chat mount root. The shell owns the
/// error banner, header (title + meta + back button + extra controls + overflow
/// menu), provider strip, and the scrollable transcript wrapper; `body` is the
/// view-specific content.
///
/// Options:
///   title         — h2 heading text.
///   meta          — small line under the title (run id · status · score, etc.).
///   stripTitle    — the provider-strip section heading (e.g. "Scorecard").
///   stripBody     — optional subtitle under the strip heading.
///   controls      — extra header buttons (e.g. the definition Edit button).

///   bodyClass     — extra class on the centered body wrapper.
///   body          — the view-specific HTML.
export function benchmarkSubpage({ title, meta, stripTitle, stripBody = "", controls = "", bodyClass = "", body }) {
  patch(chat, `
    ${renderErrorBanner()}
    <header class="chat-header centered">
      <div class="chat-heading">
        <h2 class="chat-title">${title}</h2>
        ${meta ? `<p class="meta">${meta}</p>` : ""}
      </div>
      <div class="chat-controls">
        <button type="button" data-action="back-to-lab">← Back to ${backLabel()}</button>
        ${controls}
      </div>
    </header>
    <section class="provider-strip centered">
      <div class="provider-strip-label"><h3>${stripTitle}</h3>${stripBody ? `<p>${stripBody}</p>` : ""}</div>
    </section>
    <section id="transcript" class="transcript">
      <div class="centered${bodyClass ? ` ${bodyClass}` : ""}">${body}</div>
    </section>`);
}
