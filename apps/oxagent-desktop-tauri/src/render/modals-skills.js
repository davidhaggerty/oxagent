// Skill + session modals: skill create/edit/view/import, the archived-threads
// list, and the confirmation dialog wiring. These all build on the modal
// primitives in _internal.js.

import { state, esc, chatTimeText, fullInstantText } from "../state.js";
import { renderMarkdown } from "../lib/markdown.js";
import { showModal, simpleModal, modalHead } from "./_internal.js";

// `existing` set ⇒ edit (PUT, name locked); omitted ⇒ create (POST). The
// instructions field is the SKILL.md body — the gateway assembles frontmatter.
export function skillModal(existing) {
  const isEdit = Boolean(existing);
  const skill = existing || {};
  simpleModal(
    isEdit ? "Edit Skill" : "New Skill",
    isEdit
      ? `Rewrite the “${skill.name}” package under .agents/skills.`
      : "Create a new package at <workspace>/.agents/skills/<name>/SKILL.md.",
    `<form class="form-stack" data-form="skill">
      ${isEdit ? `<input type="hidden" name="original_name" value="${esc(skill.name)}">` : ""}
      <label>Name <span class="hint">lowercase, digits, single hyphens</span><input name="name" autofocus value="${esc(skill.name || "")}" required ${isEdit ? "readonly" : ""} pattern="[a-z0-9]+(-[a-z0-9]+)*" title="Lowercase letters, digits, and single hyphens (e.g. my-skill)"></label>
      <label>Description<span class="hint">shown to the model + the Skills tab</span><input name="description" value="${esc(skill.description || "")}" required></label>
      <label>Short description <span class="hint">≤250 chars; shown in the brief + autocomplete</span><input name="short_description" value="${esc(skill.short_description || "")}" maxlength="250" placeholder="One-line summary"></label>
      <label>When to use <span class="hint">extra guidance for the model</span><input name="when_to_use" value="${esc(skill.when_to_use || "")}" placeholder="e.g. Before opening a PR"></label>
      <div class="form-row">
        <label>License<input name="license" value="${esc(skill.license || "")}" placeholder="e.g. MIT"></label>
        <label>Compatibility<input name="compatibility" value="${esc(skill.compatibility || "")}" placeholder="e.g. oxagent>=0.4"></label>
      </div>
      <label>Keyword triggers <span class="hint">comma-separated; auto-injects when a keyword appears in the message</span><input name="triggers" value="${esc((skill.triggers || []).join(", "))}" placeholder="e.g. rust, cargo"></label>
      <label class="check"><input type="checkbox" name="advertise" ${skill.advertise === false ? "" : "checked"}> Show in the model's skill brief <span class="hint">off: hidden from the listing; skill_load and triggers still work</span></label>
      <label>Instructions (Markdown body)<textarea name="instructions" rows="12" required>${esc(skill.instructions || "")}</textarea></label>
      <div class="button-row"><button type="button" data-action="close-modal">Cancel</button><button class="primary" type="submit">${isEdit ? "Save" : "Create"}</button></div>
    </form>`
  );
}

export function skillViewModal(skill) {
  const meta = [];
  if (skill.license) meta.push(`License: ${skill.license}`);
  if (skill.compatibility) meta.push(`Compat: ${skill.compatibility}`);
  // Render the SKILL.md body as markdown, matching every other doc surface in
  // the app — a raw <pre> would show the "## Usage" / "- bullet" source markup.
  const subtitle = [skill.description || "", ...meta, skill.package_hash || ""].filter(Boolean).join(" · ");
  simpleModal(
    skill.name,
    `${esc(subtitle)}`,
    `<div class="skill-body markdown-body skill-view-body">${renderMarkdown(skill.instructions || "")}</div>
    <div class="button-row"><button type="button" data-action="edit-skill" data-skill="${esc(skill.name)}">Edit</button><button type="button" data-action="close-modal">Close</button></div>`
  );
}

export function skillImportModal() {
  simpleModal(
    "Import Skills",
    "Copy packages from another project's .agents/skills directory.",
    `<form class="form-stack" data-form="skill-import">
      <label>Source skills directory<input name="path" autofocus placeholder="/path/to/other-project/.agents/skills" required spellcheck="false"></label>
      <label class="check"><input type="checkbox" name="force"> Overwrite packages with the same name</label>
      <div class="button-row"><button type="button" data-action="close-modal">Cancel</button><button class="primary" type="submit">Import</button></div>
    </form>`
  );
}

export function archiveModal({ back = "" } = {}) {
  const all = state.archivedSessions || [];
  // Local filter so a user with many archived threads can find one without
  // scrolling the whole list. Matches title or preview (case-insensitive).
  const filter = (state.archiveFilter || "").toLowerCase().trim();
  const sessions = filter
    ? all.filter((s) => {
        const title = (s.title || s.session_id || "").toLowerCase();
        const preview = (s.preview || "").toLowerCase();
        return title.includes(filter) || preview.includes(filter);
      })
    : all;
  const filterInput = all.length > 5
    ? `<input class="archive-search" data-input="archive-search" placeholder="Filter archived threads…" value="${esc(state.archiveFilter || "")}" aria-label="Filter archived threads" />`
    : "";
  const emptyMsg = filter
    ? `<p class="empty">No archived threads match “${esc(state.archiveFilter)}”.</p>`
    : `<p class="empty">No archived threads.</p>`;
  showModal(`
    ${modalHead({ title: "Archived Threads", subtitle: `${all.length} archived conversation${all.length === 1 ? "" : "s"}.`, back })}
    ${filterInput}
    <div class="thread-list archive-list">
      ${sessions.map((session) => {
        // Chat-appropriate recency (, the rail convention from cycle
        // 57): today's archives show the time, older ones the date; the hover
        // Carries the full instant.
        const fullWhen = session.updated_at
          ? fullInstantText(session.updated_at)
          : "";
        return `
        <article class="thread-card" data-context="archived-thread" data-session="${esc(session.session_id)}">
          <span class="thread-card-title"><strong>${esc(session.title || session.session_id)}</strong><time title="${esc(fullWhen)}">${esc(chatTimeText(session.updated_at))}</time></span>
          <span class="preview">${esc(session.preview || "No messages")}</span>
          <div class="button-row archive-row-actions">
            <button type="button" data-action="unarchive-session" data-session="${esc(session.session_id)}">Restore</button>
            <button type="button" data-action="select-archived-session" data-session="${esc(session.session_id)}">Open</button>
          </div>
        </article>`;
      }).join("") || emptyMsg}
    </div>`);
}

// The keyboard-shortcuts cheatsheet. The bindings are bound in actions.js's
// global keydown listener; this modal is the only place they're listed for a
// user who hasn't read the source. Kept in sync manually with the listener —
// the bindings are few and stable. `mod` shows ⌘ on macOS, Ctrl elsewhere (the
// listener accepts either metaKey or ctrlKey).
export function shortcutsModal() {
  // Show the platform-appropriate modifier glyph. The listener accepts either
  // metaKey or ctrlKey, but the cheatsheet should show what the user actually
  // presses: ⌘ on macOS, Ctrl elsewhere. The old "⌘ Ctrl" literal read as
  // "press both together" — confusing on every platform.
  const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || "");
  const mod = isMac ? "⌘" : "Ctrl";
  const alt = isMac ? "⌥" : "Alt";
  const groups = [
    {
      title: "Global",
      items: [
        [`? /`, "Show this shortcuts cheatsheet"],
        [`${mod} K`, "Focus thread search"],
        [`${mod} N`, "New Thread"],
        [`${mod} B`, "Toggle nav rail"],
        [`${mod} R`, "Reload the Canvas pane (when the Canvas tab is showing)"],
        // The zoom keys drive the native webview. The browser build has no
        // such binding to offer — the host browser owns ⌘±/⌘0 there — so
        // listing them in that build would name three keys that do nothing
        // in this app.
        ...(state.webMode ? [] : [
          [`${mod} + / ${mod} −`, "Zoom the interface in and out"],
          [`${mod} 0`, "Reset the interface zoom"],
        ]),
        [`1 2 3 4`, "Switch to Chat / Command / Benchmarks / Analytics (rail order)"],
        // One Esc row, one behavior description: the key
        // Clears a focused filter input first, then closes the
        // topmost overlay; with none open it interrupts the active run (the
        // Stop button). Was duplicated in the Composer group with conflicting
        // wording.
        [`Esc`, "Clear the focused filter; close the topmost overlay; with none open, interrupt the active run"],
      ],
    },
    {
      title: "Composer",
      items: [
        [`Enter`, "Send message"],
        [`Shift Enter`, "New line"],
        [`${mod} Enter`, "Send message (alternate)"],
        // `/` appears twice in this sheet, so the two rows are told apart by
        // WHERE you are: the Global row is the not-typing cheatsheet, this one
        // is the trigger while you are typing. It is a mid-draft trigger —
        // type `/` anywhere in a message and the command & skills list opens
        // there — which is the only place an operator can learn it exists.
        [`/`, "Open the command & skills list — works anywhere in your draft"],
        // ⌥V drives the composer mic (voice dictation). Desktop-only — the
        // web build has no capture shell, same gate as the zoom rows above.
        ...(state.webMode ? [] : [[`${alt} V`, "Start or stop voice dictation"]]),
      ],
    },
    {
      title: "Navigation",
      items: [
        [`Tab ↹`, "Move between controls"],
        [`Enter Space`, "Activate the focused control"],
        // The keyboard context-menu key: Shift+F10 or the
        // ContextMenu key opens the menu for the focused thread/run/message
        // Card — the same menu right-click shows.
        [`Shift F10`, "Open the context menu for the focused item"],
      ],
    },
  ];
  const sections = groups.map((g) => `
    <section class="shortcuts-group">
      <h3>${esc(g.title)}</h3>
      <dl>
        ${g.items.map(([key, desc]) => `<dt><kbd>${esc(key)}</kbd></dt><dd>${esc(desc)}</dd>`).join("")}
      </dl>
    </section>`).join("");
  showModal(`${modalHead({ title: "Keyboard Shortcuts" })}
    <div class="shortcuts-body">${sections}</div>`);
}
