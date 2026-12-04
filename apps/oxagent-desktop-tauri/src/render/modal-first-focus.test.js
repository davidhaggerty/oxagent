// Modal first-focus contract (UI/UX audit, L2/L5): every form modal
// marks its primary first field with [autofocus] so the keyboard user lands in
// the field they opened the modal for — not on the header's close × (the first
// focusable in DOM order, where an immediate Enter dismisses the dialog).
// showModal() honors [autofocus] over first-in-DOM order, and the re-render
// path only re-seats it when a non-text modal control held focus, so mid-typing
// swaps never yank the caret. The four modals that already did this (rename
// thread, rename benchmark run, schedule create, prompt-draft save) pin the
// house convention; these pins hold the rest of the family to it.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const read = (p) => readFileSync(join(__dirname, p), "utf8");

describe("form modals focus their primary field", () => {
  for (const [file, needle, label] of [
    ["actions/sessions.js", 'data-form="workspace"><input name="project_root" autofocus', "Thread Workspace input"],
    ["render/modals-skills.js", '<input name="name" autofocus value=', "skill create/edit name input"],
    ["render/modals-skills.js", '<input name="path" autofocus placeholder=', "skill import path input"],
    ["render/editor.js", '<input name="name" autofocus data-input="benchmark-name"', "benchmark editor name input"],
    ["render/guidance.js", '<input name="name" type="text" autofocus required', "guidance add name input"],
    ["render/system-prompt.js", '<textarea name="system_prompt" rows="10" autofocus', "system prompt textarea"],
    ["render/project-memory.js", 'class="memory-editor" rows="14" autofocus', "project memory textarea"],
    ["render/providers.js", '<select name="preset" autofocus data-action="provider-preset">', "inline provider preset select"],
    ["render/providers.js", '<select name="preset" autofocus data-action="provider-preset" data-form-type="connection">', "connection preset select"],
    ["render/benchmarks/storage.js", '<select name="scope" autofocus data-input="select">', "storage purge scope select"],
  ]) {
    it(`marks the ${label} with autofocus`, () => {
      expect(read(join("../", file))).toContain(needle);
    });
  }

  it("already-focused modals keep their autofocus (the convention's origin)", () => {
    const sessions = read(join("../", "actions/sessions.js"));
    expect(sessions).toMatch(/data-form="rename-session"[\s\S]*?autofocus/);
    expect(read(join("../", "actions/benchmark-runs.js"))).toMatch(/data-form="rename-benchmark-run"[\s\S]*?autofocus/);
    expect(read(join("../", "render/schedules.js"))).toMatch(/required placeholder="e\.g\. Morning[^>]*autofocus/);
    expect(read(join("../", "render/prompt-drafts.js"))).toMatch(/required placeholder="What is this p[^>]*autofocus/);
  });

  it("confirm dialogs focus Cancel, not the header close × ", () => {
    // The confirm body's DOM puts the header × first, so without autofocus the
    // dialog opens on the close button — one accidental Enter dismisses, but
    // the safe default for a destructive-action dialog is the non-destructive
    // choice: focus Cancel (Enter = dismiss deliberately), Tab once to reach
    // the verb. showModal() honors [autofocus] over first-in-DOM order.
    const internal = read("./_internal.js");
    expect(internal).toMatch(
      /<div class="confirm-actions">\s*<button type="button" data-action="close-modal" autofocus>Cancel<\/button>/,
    );
  });
});
