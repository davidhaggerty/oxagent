// Skills view tests: the search filter and the
// class-based action row.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { skillHueToken } from "../lib/tool-style.js";
import { skillsTab } from "./skills.js";

beforeEach(() => {
  state.skills = [
    { name: "rust-lint", scope: "workspace", enabled: true, description: "Lint Rust code", short_description: "Lint Rust code" },
    { name: "python-pack", scope: "bundled", enabled: true, description: "Package Python projects" },
  ];
  state.skillsError = null;
  state.skillsSearch = "";
  state.info = { workspace: "/tmp/w" };
});

describe("skillsTab search filter", () => {
  it("shows every skill with an empty filter", () => {
    const node = parse(skillsTab());
    expect(node.querySelectorAll(".benchmark-definition")).toHaveLength(2);
    expect(node.textContent).toContain("rust-lint");
    expect(node.textContent).toContain("python-pack");
  });

  it("filters by name or description, case-insensitively", () => {
    state.skillsSearch = "PYTHON";
    const node = parse(skillsTab());
    expect(node.textContent).toContain("python-pack");
    expect(node.textContent).not.toContain("rust-lint");
  });

  it("shows a no-match message for an empty result", () => {
    state.skillsSearch = "zzz";
    const node = parse(skillsTab());
    expect(node.textContent).toContain("No skills match");
  });

  it("gives every card the skill's own mark in its own hue (no shared letter)", () => {
    // A grid of identical tiles tells the operator nothing about WHICH skill
    // they are looking at, so every card carries that skill's own mark and
    // hue. The hue is the SAME resolver the transcript's skill_load row uses,
    // so the two surfaces cannot drift apart.
    const hueOf = (name) => skillHueToken(name).replace("--tool-", "");
    const node = parse(skillsTab());
    const avatars = [...node.querySelectorAll('[data-context="skill"] .skill-avatar')];
    expect(avatars).toHaveLength(2);
    expect(node.querySelector(".benchmark-icon").textContent).not.toContain("S");
    for (const avatar of avatars) {
      const card = avatar.closest('[data-context="skill"]');
      const mark = avatar.querySelector(".tc-id");
      expect(mark.getAttribute("class")).toBe(`tc-id tc-id--${hueOf(card.dataset.skill)}`);
      expect(avatar.querySelector("svg")).not.toBeNull();
    }
    // Two names that hash to different slots read as different skills at a
    // glance; the resolver is name-derived, so the hue is stable across
    // sessions and needs no catalog lookup to render.
    expect(hueOf("rust-lint")).not.toBe(hueOf("python-pack"));
  });

  it("renders the search input and class-based action row (no inline styles)", () => {
    const node = parse(skillsTab());
    expect(node.querySelector('[data-input="skills-search"]')).not.toBeNull();
    expect(node.querySelector(".skills-actions")).not.toBeNull();
    expect(node.querySelector(".skills-scroll")).not.toBeNull();
    expect(node.querySelector(".centered").getAttribute("style")).toBeNull();
  });

  it("the error branch also uses the class, no inline styles", () => {
    state.skillsError = "catalog unreachable";
    const node = parse(skillsTab());
    expect(node.querySelector(".skills-scroll")).not.toBeNull();
    expect(node.querySelector(".centered").getAttribute("style")).toBeNull();
    expect(node.textContent).toContain("Retry");
  });

});
