// The voice pass on high-traffic toasts (F-DEL-3). The delight loop's Voice
// metric counts strings that are not verb-first, not actionable, or longer
// than two lines; this pins the audited set so a later edit cannot quietly
// walk a copy back to the shape the audit rejected.
//
// It asserts the RULES rather than a snapshot, so a rewrite that still reads
// right passes and one that regresses fails:
//   · no passive construction ("was compressed") — say who did what
//   · no hedged non-action ("consider …") — name the action or say nothing
//   · no jargon parenthetical in place of the next step
//   · confirmations end with a period, matching the app's ~30 others

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");

// The audited set — file + the line the census flagged, plus its post-pass
// text. A line number that has moved is fine (the string is the contract).
const AUDITED = [
  ["state/streaming.js", "Compressed history to fit the context window."],
  ["state/streaming.js", "Context is almost full — compact now to free room."],
  ["actions/canvas.js", "Can't reveal — this session has no project root."],
  ["actions/canvas.js", "Screenshots attach in the desktop app — use an @-mention to stage a workspace file here."],
  ["clipboard-attachments.js", "Open a thread before pasting files in."],
  ["actions/sessions.js", "Error copied to clipboard."],
  ["actions/sessions.js", "Couldn't copy the error."],
];

const PASSIVE = /\b(was|were|is|are)\s+\w+(ed|en)\b/i;
const HEDGE = /\b(consider|maybe|might want|you could)\b/i;
const JARGON = /\(no [a-z ]+ here\)/i;

describe("audited toast copy stays in voice", () => {
  it.each(AUDITED)("%s carries %s", (file, text) => {
    const src = readFileSync(join(SRC, file), "utf8");
    expect(src).toContain(`"${text}"`);
  });

  it("the partial-failure toast names what happens next, from the one shared create flow", () => {
    // create-session and create-session-here share createThread, so the copy
    // lives at one site instead of two.
    const src = readFileSync(join(SRC, "actions/sessions.js"), "utf8");
    const sites = src.split("Thread created — it appears on the next sidebar refresh.").length - 1;
    expect(sites).toBe(1);
    expect(src).not.toContain("Thread created, but the sidebar refresh failed.");
  });

  it("no audited string is passive, hedged, or hides the fix in a parenthetical", () => {
    for (const [, text] of AUDITED) {
      expect(PASSIVE.test(text), `passive: ${text}`).toBe(false);
      expect(HEDGE.test(text), `hedged: ${text}`).toBe(false);
      expect(JARGON.test(text), `jargon: ${text}`).toBe(false);
    }
  });

  it("confirmations terminate like the rest of the app's do", () => {
    const confirmations = AUDITED.map(([, t]) => t).filter((t) => /^(?!Couldn't|Can't)/.test(t));
    for (const text of confirmations) expect(text.endsWith(".")).toBe(true);
  });
});

// Severity has to agree with what the message says. `showToast` normalizes the
// legacy "error" name to "bad", which carries failure ink AND role="alert" —
// so a toast that only reports "nothing to do" or "it's already fine" shown at
// that severity makes the app's most serious signal mean less each time it
// fires. Audited sites, pinned so the ink and the words cannot drift apart.
describe("severity matches the message's intent", () => {
  const AUDITED = [
    // "Thread created" is good news; the sidebar catches up on its own poll,
    // so there is no failure the operator must act on. One site: the create
    // flows share createThread.
    ["actions/sessions.js", '"Thread created — it appears on the next sidebar refresh.", "info"', 1],
    // The update check succeeded — there was simply nothing to install.
    ["actions/_internal.js", '"No update pending.", "info"', 1],
    // Nothing failed: the thread has no message to replay, so Retry sent the
    // continue nudge instead — info ink, never the alert severity.
    ["actions/command-center.js", '"No user message to re-send — sent a continue nudge instead.", "info"', 1],
    ["state/streaming.js", '"No user message to re-send — sent a continue nudge instead.", "info"', 1],
  ];

  it.each(AUDITED)("%s carries the audited severity", (file, snippet, sites) => {
    const src = readFileSync(join(SRC, file), "utf8");
    expect(src.split(snippet).length - 1).toBe(sites);
  });

  it("none of them regressed to failure ink", () => {
    const failures = /"Thread created — it appears on the next sidebar refresh.", "(error|bad)"|"No update pending.", "(error|bad)"|"No user message to re-send[^"]*", "(error|bad)"/;
    for (const [file] of AUDITED) {
      expect(failures.test(readFileSync(join(SRC, file), "utf8")), file).toBe(false);
    }
  });
});