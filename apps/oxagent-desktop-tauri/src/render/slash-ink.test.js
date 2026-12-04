// Slash commands and skills inside an operator's own message.
//
// The composer mirror draws a command as its palette mark while it is being
// typed; the transcript used to hand the same words back as plain prose, so the
// turn lost the identity the operator had just been shown. `slash-ink.js` is the
// one recognizer behind both surfaces, and `slashChipsHtml` is the bubble's
// rendering of it: the mark, then the word, in the command's or skill's ink.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { scanSlashRuns, slashChipsHtml, slashInkKey } from "./slash-ink.js";

const SKILLS = ["design-review", "code-review", "release-notes"];

const html = (markup) => {
  const div = document.createElement("div");
  div.innerHTML = markup;
  return div;
};

const visibleText = (markup) => html(markup).textContent;

// Which spans got chip markup, in document order.
const chips = (markup) => [...html(markup).querySelectorAll(".slash-ink")];

describe("scanSlashRuns — which words the palette owns", () => {
  it("finds a catalog command at the start of a message", () => {
    const [run] = scanSlashRuns("/goal ship the release", SKILLS);
    expect(run).toMatchObject({ kind: "command", word: "/goal", start: 0, end: 5 });
  });

  it("finds a command mid-sentence, word-boundary anchored", () => {
    const [run] = scanSlashRuns("then run /clear and carry on", SKILLS);
    expect(run).toMatchObject({ kind: "command", word: "/clear", start: 9 });
  });

  it("covers the prefix AND the name of an explicit `/skill <name>`", () => {
    const [run] = scanSlashRuns("/skill code-review fix it", SKILLS);
    expect(run).toMatchObject({ kind: "skill", word: "/skill", name: "code-review", start: 0 });
    // The run ends after the name, so the argument that follows is untouched.
    expect(run.end).toBe("/skill code-review".length);
  });

  it("recognizes the direct `/<name>` skill form", () => {
    const [run] = scanSlashRuns("/code-review fix it", SKILLS);
    expect(run).toMatchObject({ kind: "skill", word: "/code-review", name: "code-review", end: 12 });
  });

  it("leaves paths, URLs, and dates alone", () => {
    // A slash inside a word is prose, never a command — the same rule the
    // palette's trigger uses.
    for (const text of [
      "read src/render/chat.js",
      "open https://example.com/a/b please",
      "shipped 2026/10/02",
      "and/or",
    ]) {
      expect(scanSlashRuns(text, SKILLS), text).toEqual([]);
    }
  });

  it("ignores a slash word neither the catalog nor a skill claims", () => {
    expect(scanSlashRuns("/not-a-command do it", SKILLS)).toEqual([]);
  });

  it("falls back to the `/skill` command when the name is not an enabled skill", () => {
    // `/skill` is itself a catalog command, so an unknown name leaves the
    // command run standing (the name is just its argument) — the composer makes
    // the same call rather than inventing a skill identity for an unknown word.
    const [run] = scanSlashRuns("/skill not-enabled do it", SKILLS);
    expect(run).toMatchObject({ kind: "command", word: "/skill", end: "/skill".length });
  });

  it("finds both runs in a message that carries two", () => {
    const runs = scanSlashRuns("/goal first, then /code-review", SKILLS);
    expect(runs.map((run) => run.word)).toEqual(["/goal", "/code-review"]);
  });
});

describe("slashChipsHtml — the bubble keeps the word behind the mark", () => {
  it("draws a command as its own mark plus the command word", () => {
    const markup = slashChipsHtml("/goal ship it", SKILLS);
    const [chip] = chips(markup);
    expect(chip.classList.contains("slash-ink--command")).toBe(true);
    expect(chip.querySelector(".slash-ink__glyph svg")).toBeTruthy();
    expect(chip.querySelector(".slash-ink__label").textContent).toBe("/goal");
    // Nothing of the operator's message is lost: the chip only ADDS identity.
    expect(visibleText(markup)).toBe("/goal ship it");
  });

  it("names the command in the chip's hover title", () => {
    const [chip] = chips(slashChipsHtml("/plan", SKILLS));
    expect(chip.getAttribute("title")).toMatch(/plan mode/i);
  });

  it("draws an explicit `/skill <name>` as the wand and the NAME", () => {
    const markup = slashChipsHtml("/skill code-review fix the glyph", SKILLS);
    const [chip] = chips(markup);
    expect(chip.classList.contains("slash-ink--skill")).toBe(true);
    expect(chip.querySelector(".slash-ink__glyph svg")).toBeTruthy();
    // The `/skill` prefix is what the mark stands in for, so the name is what
    // follows it — the composer makes the same trade.
    expect(chip.querySelector(".slash-ink__label").textContent).toBe("code-review");
    expect(visibleText(markup)).toBe("code-review fix the glyph");
  });

  it("wears the skill's own hue, the palette row's resolver", () => {
    const [chip] = chips(slashChipsHtml("/code-review fix it", SKILLS));
    expect(chip.getAttribute("style")).toContain("--skill-hue: var(--tool-skill-");
  });

  it("keeps the slash of the direct `/<name>` form", () => {
    const [chip] = chips(slashChipsHtml("/code-review fix it", SKILLS));
    expect(chip.querySelector(".slash-ink__label").textContent).toBe("/code-review");
    expect(visibleText(slashChipsHtml("/code-review fix it", SKILLS))).toBe("/code-review fix it");
  });

  it("leaves ordinary prose byte-for-byte, escaping intact", () => {
    const draft = "read src/render/chat.js, see https://example.com/a/b, then <b>ship</b>";
    const markup = slashChipsHtml(draft, SKILLS);
    expect(chips(markup)).toHaveLength(0);
    expect(markup).toBe(
      "read src/render/chat.js, see https://example.com/a/b, then &lt;b&gt;ship&lt;/b&gt;",
    );
  });

  it("escapes the whole message — a command run can never inject markup", () => {
    const markup = slashChipsHtml("/goal <img src=x onerror=alert(1)>", SKILLS);
    expect(markup).not.toContain("<img");
    expect(html(markup).querySelector("img")).toBeNull();
    expect(chips(markup)).toHaveLength(1);
  });

  it("draws each of several runs in order", () => {
    const markup = slashChipsHtml("/goal first, then /code-review it", SKILLS);
    expect(chips(markup).map((chip) => chip.querySelector(".slash-ink__label").textContent))
      .toEqual(["/goal", "/code-review"]);
  });

  it("draws a skill only while the catalog enables it", () => {
    expect(chips(slashChipsHtml("/code-review fix it", []))).toHaveLength(0);
    expect(visibleText(slashChipsHtml("/code-review fix it", []))).toBe("/code-review fix it");
  });
});

describe("slashInkKey — the memo's view of the catalog", () => {
  it("changes when the enabled skill set changes", () => {
    const before = (state.skills = []);
    const first = slashInkKey();
    expect(first).toBe("");
    state.skills = [{ name: "code-review", enabled: true }];
    expect(slashInkKey()).toBe("code-review");
    // A catalog swapped back to the same array identity re-uses the answer.
    state.skills = before;
    expect(slashInkKey()).toBe("");
  });
});

describe("the transcript renders the operator's command with its mark", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.history = [];
    state.historyLoading = false;
    state.historyOffset = 0;
    state.streaming = null;
    state.sendingSessionId = null;
    state.drafts = {};
    state.attachments = [];
    state.oxloop = null;
    state.todos = [];
    state.error = null;
    state.skills = [];
    state.providerConfig = { providers: [] };
    state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  });

  it("puts the chip in the user bubble and leaves the assistant's prose alone", () => {
    state.history = [
      { id: 1, role: "user", content: "/goal ship the release", timestamp: "2026-10-02T10:00:00Z" },
      { id: 2, role: "assistant", content: "Run /goal yourself, please.", timestamp: "2026-10-02T10:00:01Z" },
    ];
    renderChat();
    const userBody = chat.querySelector('.message.user .message-content');
    expect(userBody.querySelector(".slash-ink--command")).toBeTruthy();
    // Model prose is markdown, not operator input: a slash in it stays text.
    const assistantBody = chat.querySelector('.message.assistant .message-content');
    expect(assistantBody.querySelector(".slash-ink")).toBeNull();
    expect(assistantBody.textContent).toContain("/goal");
  });

  it("re-resolves a skill chip when the catalog loads after the first paint", () => {
    // The skills catalog arrives on its own poll, after history: a row painted
    // in between must not be stuck as prose by the per-block memo.
    const row = { id: 1, role: "user", content: "/code-review fix it", timestamp: "2026-10-02T10:00:00Z" };
    state.history = [row];
    renderChat();
    expect(chat.querySelector(".slash-ink--skill")).toBeNull();
    state.skills = [{ name: "code-review", enabled: true }];
    renderChat();
    expect(chat.querySelector(".slash-ink--skill")).toBeTruthy();
  });

  it("keeps an argument the operator wrote after the command readable", () => {
    state.history = [
      { id: 1, role: "user", content: "/plan on", timestamp: "2026-10-02T10:00:00Z" },
    ];
    renderChat();
    const body = chat.querySelector(".message.user .message-content");
    expect(body.textContent).toBe("/plan on");
  });
});
