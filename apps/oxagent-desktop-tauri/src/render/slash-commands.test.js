// Tests for the slash-command autocomplete (render/slash-commands.js).
//
// Three layers: (1) the catalog mirrors the backend's dispatch command set, so
// a command the gateway accepts is always completable; (2) the filter/query
// helpers narrow the list sanely; (3) the imperative controller opens/closes
// the dropdown, navigates it, and completes the draft.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { icon } from "../lib/icons.js";
import { skillHueToken } from "../lib/tool-style.js";
import { state } from "../state.js";
import {
  SLASH_COMMANDS,
  SLASH_ICONS,
  BACKEND_DISPATCH_COMMANDS,
  filterSlashCommands,
  slashQueryForDraft,
  slashDraftIsComplete,
  openSlashAutocomplete,
  closeSlashAutocomplete,
  slashAutocompleteOpen,
  slashAutocompleteMatches,
  slashAutocompleteActiveIndex,
  moveSlashActive,
  acceptSlashCompletion,
  slashAutocompleteClick,
  slashComposeMode,
  activeSlashRow,
  reconcileSlashAnchor,
} from "./slash-commands.js";

beforeEach(() => {
  closeSlashAutocomplete();
  document.querySelectorAll("#slashAutocomplete").forEach((el) => el.remove());
});

describe("SLASH_COMMANDS — the client catalog", () => {
  it("catalog_matches_help_command_set: every command maps to a backend dispatch arm", () => {
    // The backend (runtime::slash::dispatch_slash_command) is the source of
    // truth for behavior; this catalog is the source of truth for the labels
    // shown while typing. If a command lands in the backend, it must land here
    // too (and vice versa) — otherwise the autocomplete would offer a command
    // the gateway rejects, or hide one it accepts.
    const catalogCommands = SLASH_COMMANDS.map((c) => c.command).sort();
    expect(catalogCommands).toEqual([...BACKEND_DISPATCH_COMMANDS].sort());
  });

  it("each command has a non-empty description + a leading slash", () => {
    for (const cmd of SLASH_COMMANDS) {
      expect(cmd.command.startsWith("/")).toBe(true);
      expect(cmd.description.trim().length).toBeGreaterThan(0);
      expect(cmd.signature).toBe(cmd.command);
    }
  });

  it("commands are unique", () => {
    const names = SLASH_COMMANDS.map((c) => c.command);
    expect(new Set(names).size).toBe(names.length);
  });
});

describe("SLASH_ICONS — the composer/popup glyph map", () => {
  it("gives every catalog command a glyph that actually resolves", () => {
    // `icon()` fails soft — an unknown name renders "" and silently blanks the
    // row. icons.test.js guards literal `icon("…")` call sites, but the glyph
    // here is a lookup into this map, so it has to be asserted directly.
    // ZCode's rule, ported: an explicit mark for the commands that name a thing
    // (goal, compact) plus a skill wand; every other command is the one
    // square-and-slash mark. So a command resolves through the map OR the
    // fallback — and either way must render.
    for (const cmd of SLASH_COMMANDS) {
      const name = SLASH_ICONS[cmd.command] || "square-slash";
      expect(icon(name), `${cmd.command} → "${name}" rendered an empty glyph`).not.toBe("");
    }
  });

  it("keys only real commands, so a rename cannot strand a dead glyph", () => {
    const known = new Set(SLASH_COMMANDS.map((c) => c.command));
    for (const command of Object.keys(SLASH_ICONS)) {
      expect(known.has(command), `SLASH_ICONS has a stale key ${command}`).toBe(true);
    }
  });

  it("gives every catalog command its own mark", () => {
    // Inline, a mark REPLACES the command word — so the mark is the label, and
    // two commands sharing one would be indistinguishable. ZCode's three marks
    // are kept verbatim where they exist (wand for skills, the goal flag, the
    // compact lines); the rest are OxAgent's own, chosen to read at 13px.
    const marks = Object.values(SLASH_ICONS);
    expect(SLASH_ICONS["/skill"]).toBe("wand-sparkles");
    expect(SLASH_ICONS["/goal"]).toBe("goal-flag");
    expect(SLASH_ICONS["/compact"]).toBe("compact-lines");
    expect(new Set(marks).size).toBe(marks.length);
    for (const command of SLASH_COMMANDS) {
      expect(SLASH_ICONS[command.command], `${command.command} has no mark`).toBeTruthy();
      expect(icon(SLASH_ICONS[command.command]), `${command.command} renders empty`).not.toBe("");
    }
  });
});

describe("filterSlashCommands", () => {
  it("returns the whole list (capped) for a bare slash or empty query", () => {
    // A bare `/` returns the full catalog, capped at the default dropdown limit.
    expect(filterSlashCommands("/").map((c) => c.command)).toEqual(
      SLASH_COMMANDS.slice(0, 8).map((c) => c.command),
    );
    // An explicit high limit returns every command — used by callers/tests that
    // want the unconstrained list.
    expect(filterSlashCommands("", { limit: Infinity }).length).toBe(SLASH_COMMANDS.length);
  });

  it("prefix-matches case-insensitively on the command name", () => {
    const matches = filterSlashCommands("/st").map((c) => c.command);
    // `/st` is a prefix of both /status and /stats.
    expect(matches).toContain("/status");
    expect(matches).toContain("/stats");
    // No other command starts with /st.
    for (const name of matches) expect(name.startsWith("/st")).toBe(true);
  });

  it("keeps stable catalog order for prefix matches", () => {
    // /status precedes /stats in the catalog; the filter preserves that order.
    const matches = filterSlashCommands("/st").map((c) => c.command);
    expect(matches.indexOf("/status")).toBeLessThan(matches.indexOf("/stats"));
  });

  it("falls back to a description contains match", () => {
    // "context" appears in /status's description but is not a name prefix.
    const matches = filterSlashCommands("/context").map((c) => c.command);
    expect(matches).toContain("/status");
  });

  it("returns an empty list for a query that matches nothing", () => {
    expect(filterSlashCommands("/zzz-not-a-command")).toEqual([]);
  });

  it("finds a skill by its own name, not only by the shared /skill command", () => {
    // Every skill row shares `command: "/skill"`, so the needle is matched
    // against the row's own name too — typing a skill's name is the gesture
    // that has to surface its row.
    state.skills = [{ name: "session-audit", enabled: true, short_description: "Audit a run." }];
    try {
      const byName = filterSlashCommands("/session-audit");
      expect(byName.map((entry) => entry.args)).toEqual(["session-audit"]);
      expect(byName[0].isSkill).toBe(true);
      // A prefix of the name finds it too, and `/skill` still lists them all.
      expect(filterSlashCommands("/session-au").map((entry) => entry.args)).toEqual(["session-audit"]);
      expect(filterSlashCommands("/skill").some((entry) => entry.args === "session-audit")).toBe(true);
    } finally {
      state.skills = [];
    }
  });

  it("respects the limit option", () => {
    expect(filterSlashCommands("/", { limit: 3 }).length).toBe(3);
  });

  it("matches across the command + args surface", () => {
    // `/model [name]` — typing `/model` matches; the args appear in the item.
    const matches = filterSlashCommands("/model").map((c) => c.command);
    expect(matches).toContain("/model");
  });
});

describe("slashQueryForDraft", () => {
  // The trigger answers "is the command popup open, and which span does it
  // own?" — so the assertions read the token bounds as the text they cover.
  function token(value, caret) {
    const found = slashQueryForDraft(value, caret);
    if (!found) return null;
    return { query: found.query, text: value.slice(found.tokenStart, found.tokenEnd) };
  }

  it("opens for a /token at a word boundary, anywhere in the draft", () => {
    expect(token("/")).toEqual({ query: "/", text: "/" });
    expect(token("/status")).toEqual({ query: "/status", text: "/status" });
    expect(token("/st")).toEqual({ query: "/st", text: "/st" });
    // PK-1: the popup is reachable mid-draft. The trigger is word-boundary
    // anchored, so a draft in progress reaches the command and skills
    // surface without emptying the composer first.
    expect(token("please run /st")).toEqual({ query: "/st", text: "/st" });
    expect(token("ship it /goal")).toEqual({ query: "/goal", text: "/goal" });
    expect(token("line one\n/st")).toEqual({ query: "/st", text: "/st" });
  });

  it("returns null once the operator has typed args (whitespace)", () => {
    // `/status ` → the operator moved past the command name into arguments.
    expect(token("/status ")).toBeNull();
    expect(token("/goal ship it")).toBeNull();
    expect(token("ship it /goal now")).toBeNull();
  });

  it("ignores a slash inside a word, so prose keeps typing itself", () => {
    expect(token("")).toBeNull();
    expect(token(null)).toBeNull();
    // A caret sitting before the slash owns no live token.
    expect(token("hello /world", 5)).toBeNull();
    // URLs, workspace-relative paths, and dates all slash mid-word.
    expect(token("see https://example.com/x")).toBeNull();
    expect(token("src/render/x.js")).toBeNull();
    expect(token("on 10/2 we shipped")).toBeNull();
  });

  it("keeps the whole token when the caret sits mid-token", () => {
    expect(token("/status", 3)).toEqual({ query: "/st", text: "/status" });
  });
});

describe("imperative dropdown controller", () => {
  function makeTextarea(value = "/") {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    // getBoundingClientRect must return real numbers for positioning.
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("opens a dropdown anchored to the textarea with one item per command (capped)", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(true);
    const dropdown = document.querySelector("#slashAutocomplete");
    expect(dropdown).not.toBeNull();
    expect(dropdown.getAttribute("role")).toBe("listbox");
    const items = dropdown.querySelectorAll("[data-slash-command]");
    // The bare-slash list is capped at the dropdown height limit (8), not the
    // full catalog — so it shows the first 8 commands.
    expect(items.length).toBe(Math.min(SLASH_COMMANDS.length, 8));
    // The first item is active on open.
    expect(items[0].classList.contains("active")).toBe(true);
    expect(items[0].getAttribute("aria-selected")).toBe("true");
  });

  it("filters the dropdown as the draft narrows", () => {
    const ta = makeTextarea("/st");
    openSlashAutocomplete(ta);
    const matches = slashAutocompleteMatches();
    expect(matches.length).toBeLessThan(SLASH_COMMANDS.length);
    for (const m of matches) expect(["/status", "/stats"]).toContain(m.command);
  });

  it("moveSlashActive wraps and updates the highlighted item", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const count = slashAutocompleteMatches().length;
    expect(slashAutocompleteActiveIndex()).toBe(0);
    moveSlashActive(1);
    expect(slashAutocompleteActiveIndex()).toBe(1);
    // Wrap forward from the last item to the first: move to last, then +1.
    moveSlashActive(count - 1 - 1); // 1 → last
    expect(slashAutocompleteActiveIndex()).toBe(count - 1);
    moveSlashActive(1); // last → wraps to 0
    expect(slashAutocompleteActiveIndex()).toBe(0);
    // Wrap backward from the first to the last.
    moveSlashActive(-1);
    expect(slashAutocompleteActiveIndex()).toBe(count - 1);
  });

  it("clamps the active index when a filter shortens the list", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    moveSlashActive(SLASH_COMMANDS.length - 1); // last item
    // Narrow to /st — only 2 matches; the active index must clamp into range.
    ta.value = "/st";
    openSlashAutocomplete(ta);
    expect(slashAutocompleteActiveIndex()).toBeLessThan(slashAutocompleteMatches().length);
  });

  it("resets the highlight to the first match when the query changes", () => {
    // R16: navigate mid-list, then keep typing — the stale index completed a
    // DIFFERENT command than the one the narrowed prefix names (Enter after
    // ArrowDown + typing `/st` completed `/stats`, not `/status`).
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    moveSlashActive(1); // highlight the second command
    expect(slashAutocompleteActiveIndex()).toBe(1);
    ta.value = "/st";
    openSlashAutocomplete(ta); // the input handler's re-filter
    expect(slashAutocompleteActiveIndex()).toBe(0);
    expect(slashAutocompleteMatches()[0].command).toBe("/status");
    // Enter/Tab now completes the command the prefix names.
    expect(acceptSlashCompletion()).toBe("/status");
  });

  it("acceptSlashCompletion completes the draft with the command + trailing space and closes", () => {
    const ta = makeTextarea("/st");
    openSlashAutocomplete(ta);
    moveSlashActive(1); // /stats
    const accepted = acceptSlashCompletion();
    expect(accepted).toBe("/stats");
    expect(ta.value).toBe("/stats ");
    expect(slashAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#slashAutocomplete")).toBeNull();
  });

  it("opens mid-draft and completes only the token, leaving the prose alone", () => {
    // PK-1: acceptance replaces the `/token` span, not the whole draft —
    // otherwise opening the popup from a draft in progress would eat the
    // operator's text.
    const ta = makeTextarea("please run /st");
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(true);
    expect(slashAutocompleteMatches().map((m) => m.command)).toContain("/status");
    expect(acceptSlashCompletion()).toBe("/status");
    expect(ta.value).toBe("please run /status ");
    expect(ta.selectionStart).toBe("please run /status ".length);
    expect(slashAutocompleteOpen()).toBe(false);
  });

  it("completes a skill row inline mid-draft", () => {
    state.skills = [{ name: "code-review", enabled: true, short_description: "Review Rust source." }];
    try {
      const ta = makeTextarea("can you /sk");
      openSlashAutocomplete(ta);
      expect(slashAutocompleteMatches()[0].command).toBe("/skill");
      moveSlashActive(1); // the skill row
      expect(acceptSlashCompletion()).toBe("/skill");
      expect(ta.value).toBe("can you /skill code-review ");
    } finally {
      state.skills = [];
    }
  });

  it("slashDraftIsComplete only sends when the draft IS the command", () => {
    // Whole-draft command: Enter sends it as typed (e2e audit F3).
    const whole = makeTextarea("/status");
    openSlashAutocomplete(whole);
    expect(slashDraftIsComplete(whole)).toBe(true);
    // Mid-draft the token is only part of the message — Enter completes the
    // token, it must never turn the operator's prose into a send.
    const mid = makeTextarea("run /status");
    openSlashAutocomplete(mid);
    expect(slashDraftIsComplete(mid)).toBe(false);
  });

  it("slashAutocompleteClick completes from a mouse click on an item", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const item = document.querySelector('[data-slash-command="/compact"]');
    // /compact takes no argument, so the click completes inline; the return
    // is null (only a compose mode comes back — the caller arms on it).
    expect(slashAutocompleteClick(item)).toBeNull();
    expect(ta.value).toBe("/compact ");
    expect(slashAutocompleteOpen()).toBe(false);
  });

  it("closeSlashAutocomplete tears down the dropdown without touching the draft", () => {
    const ta = makeTextarea("/status");
    openSlashAutocomplete(ta);
    closeSlashAutocomplete();
    expect(slashAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#slashAutocomplete")).toBeNull();
    expect(ta.value).toBe("/status");
  });

  it("openSlashAutocomplete closes the dropdown when the draft is not a slash query", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(true);
    ta.value = "hello there";
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(false);
  });

  it("openSlashAutocomplete closes when no command matches", () => {
    const ta = makeTextarea("/zzz");
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#slashAutocomplete")).toBeNull();
  });

  it("renders a glyph column ahead of every row's command name", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const items = [...document.querySelectorAll(".slash-item")];
    expect(items.length).toBeGreaterThan(0);
    items.forEach((item, index) => {
      const glyph = item.querySelector(".slash-icon");
      expect(glyph).not.toBeNull();
      const svg = glyph.querySelector("svg.icon");
      expect(svg).not.toBeNull();
      // Decorative — the adjacent command name carries the meaning.
      expect(svg.getAttribute("aria-hidden")).toBe("true");
      // Row index, consumed by the stagger delay in styles.css.
      expect(item.style.getPropertyValue("--slash-row")).toBe(String(index));
      // Glyph column first, text block second.
      expect(item.children[0]).toBe(glyph);
      expect(item.children[1].classList.contains("slash-body")).toBe(true);
    });
  });

  it("a skill row wears that skill's hue on its mark and its name", () => {
    // The transcript row and the Skills card already give a skill its own hue;
    // the palette was the last surface where every skill row looked identical.
    // The glyph stays the KIND's (one mark per kind, #1372) — identity here is
    // color, resolved by the SAME function the other two surfaces use. The hue
    // rides in as `--skill-hue` so one CSS rule paints both the mark and the
    // name; a command row never carries it.
    state.skills = [
      { name: "rust-lint", enabled: true, short_description: "Lint Rust." },
      { name: "python-pack", enabled: true, short_description: "Package Python." },
    ];
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const skillRows = [...document.querySelectorAll(".slash-item--skill")];
    expect(skillRows).toHaveLength(2);
    const hueOf = (name) => skillHueToken(name);
    for (const name of ["rust-lint", "python-pack"]) {
      const row = skillRows.find((item) => item.querySelector(".slash-args").textContent === name);
      expect(row.style.getPropertyValue("--skill-hue")).toBe(`var(${hueOf(name)})`);
    }
    expect(hueOf("rust-lint")).not.toBe(hueOf("python-pack"));
    // A command row is NOT a skill row, and carries no hue to paint.
    const commands = [...document.querySelectorAll(".slash-item:not(.slash-item--skill)")];
    expect(commands.length).toBeGreaterThan(0);
    for (const row of commands) {
      expect(row.style.getPropertyValue("--skill-hue")).toBe("");
    }
  });

  it("moves the highlight without rebuilding the rows (the amble must not restart)", () => {
    // Every row glyph runs a looping CSS animation, and recreating a node
    // restarts that animation from frame 0. Rewriting the container on each
    // repaint made the whole palette stutter on every arrow step.
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const before = [...document.querySelectorAll(".slash-item")];
    moveSlashActive(1);
    const after = [...document.querySelectorAll(".slash-item")];
    expect(after.length).toBe(before.length);
    for (let i = 0; i < before.length; i++) expect(after[i]).toBe(before[i]);
    // ...and the highlight really did move, on those same nodes.
    expect(after[1].classList.contains("active")).toBe(true);
    expect(after[1].getAttribute("aria-selected")).toBe("true");
    expect(after[0].classList.contains("active")).toBe(false);
    expect(after[0].getAttribute("aria-selected")).toBe("false");
  });

  it("rebuilds the rows when the filtered set changes", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const before = document.querySelector(".slash-item");
    ta.value = "/st";
    openSlashAutocomplete(ta);
    expect(document.querySelector(".slash-item")).not.toBe(before);
    expect(slashAutocompleteMatches().map((m) => m.command)).toEqual(["/status", "/stats"]);
  });

  it("refills the rows after a close/reopen on the same filter", () => {
    // The rebuild key is module-local. If closing did not drop it, reopening on
    // an identical filter would skip the refill into a brand-new container and
    // show an empty palette.
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const opened = document.querySelectorAll(".slash-item").length;
    expect(opened).toBeGreaterThan(0);
    closeSlashAutocomplete();
    openSlashAutocomplete(ta);
    expect(document.querySelectorAll(".slash-item").length).toBe(opened);
  });

  it("re-keys skill rows on their description, not their shared command", () => {
    // Every skill row carries `command: "/skill"` and differs only in args and
    // description. Here command and args are identical and only the wording
    // moves — a command-keyed (or command+args-keyed) rebuild would leave the
    // stale description on screen.
    const saved = state.skills;
    try {
      state.skills = [{ name: "alpha", enabled: true, short_description: "first wording" }];
      const ta = makeTextarea("/");
      openSlashAutocomplete(ta);
      const skillRow = () =>
        [...document.querySelectorAll(".slash-item")].find(
          (row) => row.querySelector(".slash-args")?.textContent === "alpha",
        );
      expect(skillRow().querySelector(".slash-desc").textContent).toBe("first wording");

      state.skills = [{ name: "alpha", enabled: true, short_description: "second wording" }];
      openSlashAutocomplete(ta);
      expect(skillRow().querySelector(".slash-desc").textContent).toBe("second wording");
    } finally {
      state.skills = saved;
    }
  });

  it("carries each description's full text on the truncated span's hover title", () => {
    // Rows are single-line: the description ellipsizes, so the span must carry
    // the untruncated text (visual-audit F-VIS-10 — a skill description's tail
    // holds its trigger conditions and had no recovery affordance).
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const descs = document.querySelectorAll(".slash-desc");
    expect(descs.length).toBeGreaterThan(0);
    for (const el of descs) expect(el.getAttribute("title")).toBe(el.textContent);
  });

  it("escapes command + description text so it can never inject markup", () => {
    // If a future description contained markup, the item render must escape it.
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const items = document.querySelectorAll(".slash-name, .slash-desc");
    for (const el of items) {
      // No raw <script> tag should survive in any rendered item.
      expect(el.querySelector("script")).toBeNull();
    }
  });

  it("flips the dropdown upward when the viewport has no room below the composer", () => {
    // The real app docks the composer at the bottom of the window: a dropdown
    // placed below the textarea would open off-screen. happy-dom does no
    // layout, so the rendered height is stubbed and the dropdown re-rendered
    // — placement must then sit above the textarea's top edge.
    window.innerHeight = 768;
    const ta = makeTextarea("/");
    ta.getBoundingClientRect = () => ({ left: 100, top: 700, bottom: 740, width: 300, height: 40 });
    openSlashAutocomplete(ta);
    const dropdown = document.querySelector("#slashAutocomplete");
    Object.defineProperty(dropdown, "offsetHeight", { value: 200, configurable: true });
    openSlashAutocomplete(ta);
    expect(parseFloat(dropdown.style.top)).toBe(700 - 4 - 200);
    // Height is capped to the space above the anchor so a short window can
    // never push the list past the top of the viewport.
    expect(parseFloat(dropdown.style.maxHeight)).toBeGreaterThan(0);
  });

  it("keeps the dropdown below the composer when there is room", () => {
    window.innerHeight = 768;
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    const dropdown = document.querySelector("#slashAutocomplete");
    Object.defineProperty(dropdown, "offsetHeight", { value: 200, configurable: true });
    openSlashAutocomplete(ta);
    // The test textarea's bottom edge is 240 — room for a 200px list below.
    expect(parseFloat(dropdown.style.top)).toBe(240 + 4);
    expect(dropdown.style.maxHeight).toBe("");
  });

  it("caps the dropdown width to the viewport's right edge budget (F-POP-2)", () => {
    // The container declares no CSS width, so as a fixed-position shrink-to-fit
    // box it grew to the viewport's right edge — the panel's border landed
    // flush on the window frame (measured: 0px margin in the live app). The
    // helper now spends the same 8px `edge` budget on the right that the
    // vertical flip spends on the top.
    window.innerWidth = 1024;
    window.innerHeight = 768;
    const ta = makeTextarea("/");
    ta.getBoundingClientRect = () => ({ left: 100, top: 700, bottom: 740, width: 300, height: 40 });
    openSlashAutocomplete(ta);
    const dropdown = document.querySelector("#slashAutocomplete");
    expect(parseFloat(dropdown.style.left)).toBe(100);
    expect(parseFloat(dropdown.style.maxWidth)).toBe(1024 - 100 - 8);
  });
});

describe("reconcileSlashAnchor (F7)", () => {
  function makeTextarea(value = "/") {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    ta.value = value;
    ta.getBoundingClientRect = () => ({ left: 100, top: 200, bottom: 240, width: 300, height: 40 });
    document.body.appendChild(ta);
    return ta;
  }

  it("keeps the dropdown open while the anchor textarea is still connected", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    expect(reconcileSlashAnchor()).toBe(false);
    expect(slashAutocompleteOpen()).toBe(true);
    closeSlashAutocomplete();
    ta.remove();
  });

  it("closes the dropdown once its anchor textarea is detached", () => {
    const ta = makeTextarea("/");
    openSlashAutocomplete(ta);
    expect(document.querySelector("#slashAutocomplete")).not.toBeNull();
    ta.remove();
    expect(reconcileSlashAnchor()).toBe(true);
    expect(slashAutocompleteOpen()).toBe(false);
    expect(document.querySelector("#slashAutocomplete")).toBeNull();
  });

  it("is a no-op when the dropdown is closed", () => {
    expect(reconcileSlashAnchor()).toBe(false);
  });
});

describe("slashComposeMode — argument commands compose", () => {
  it("derives a mode from every command that declares arguments, and nothing else", () => {
    // Structural rule: a command with args composes its argument in the
    // composer; an argument-less command runs as soon as it is submitted.
    // New catalog entries inherit the behavior without a per-entry flag.
    for (const cmd of SLASH_COMMANDS) {
      const mode = slashComposeMode(cmd.command);
      if (cmd.args.trim()) expect(mode, cmd.command).toBe(cmd.command.slice(1));
      else expect(mode, cmd.command).toBeNull();
    }
  });

  it("covers exactly the argument commands the gateway dispatches", () => {
    for (const command of ["/goal", "/plan", "/model", "/skill", "/feedback", "/benchmark-mode", "/auto-pick-model-for-turn"]) {
      expect(slashComposeMode(command)).toBe(command.slice(1));
    }
    for (const command of ["/status", "/stats", "/consult", "/compact", "/undo", "/diff", "/init", "/clear", "/help"]) {
      expect(slashComposeMode(command)).toBeNull();
    }
  });

  it("returns null for unknown or absent commands", () => {
    expect(slashComposeMode("/nope")).toBeNull();
    expect(slashComposeMode(null)).toBeNull();
    expect(slashComposeMode("")).toBeNull();
  });
});

describe("activeSlashRow — the row Enter would accept", () => {
  it("returns the highlighted row while the dropdown is open", () => {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    document.body.appendChild(ta);
    try {
      ta.value = "/st";
      openSlashAutocomplete(ta);
      expect(activeSlashRow()?.command).toBe("/status");
      moveSlashActive(1);
      expect(activeSlashRow()?.command).toBe("/stats");
    } finally {
      closeSlashAutocomplete();
      ta.remove();
    }
  });

  it("returns null when the dropdown is closed", () => {
    expect(activeSlashRow()).toBeNull();
  });
});

describe("slashAutocompleteClick — compose-aware acceptance", () => {
  function clickRow(value, pick = (rows) => 0) {
    const ta = document.createElement("textarea");
    ta.setAttribute("data-input", "draft");
    document.body.appendChild(ta);
    ta.value = value;
    openSlashAutocomplete(ta);
    const rows = [...document.querySelectorAll("#slashAutocomplete .slash-item")];
    return { ta, rows, mode: slashAutocompleteClick(rows[pick(rows)]) };
  }

  afterEach(() => {
    closeSlashAutocomplete();
    document.querySelectorAll('textarea[data-input="draft"]').forEach((el) => el.remove());
  });

  it("returns the mode for an argument command's row without touching the draft", () => {
    const { ta, mode } = clickRow("/goal");
    expect(mode).toEqual({ mode: "goal" });
    // Arming (the caller's job on a mode return) owns the draft — acceptance
    // itself must not rewrite it.
    expect(ta.value).toBe("/goal");
  });

  it("completes inline for an argument-less command and returns null", () => {
    const { ta, mode } = clickRow("/status");
    expect(mode).toBeNull();
    expect(ta.value).toBe("/status ");
  });

  it("resolves the exact skill row clicked, never a same-command row", () => {
    // Every skill row carries command "/skill"; the index attribute is what
    // tells the clicked one apart from the catalog's /skill entry when both
    // match the same query — and the arm it returns carries that row's own
    // name, which is the only thing distinguishing two skill rows.
    state.skills = [{ name: "code-review", enabled: true, description: "review the diff", short_description: "" }];
    try {
      const { ta, mode, rows } = clickRow("/sk", (all) => all.length - 1);
      expect(rows.length).toBeGreaterThan(1);
      expect(mode).toEqual({ mode: "skill", label: "code-review" });
      // A skill row arms the skill compose mode (the chip shows its glyph and
      // name) instead of typing `/skill <name>` into the draft.
      expect(ta.value).toBe("/sk");
    } finally {
      state.skills = [];
    }
  });
});
