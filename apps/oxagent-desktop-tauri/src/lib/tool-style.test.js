// Tool-identity surface: every registered tool name
// maps to a unique glyph+hue combo, MCP names decode to their parts with a
// stable per-server hue, and unknown names fall back to the faint dot. The
// registered-name fixture mirrors the wire surface (crates/tools catalog +
// crates/agent tools + the crates/swarm family) — a new built-in that ships
// without a row here renders as the faint dot, which this suite can't see;
// the identity-coverage metric in the loop ledger tracks that gap.

import { describe, it, expect } from "vitest";
import { toolStyle, mcpParts, mcpHueToken, skillHueToken } from "./tool-style.js";

// The wire surface (census: crates/tools/src/catalog.rs,
// crates/agent/src/{checkpoint,goal,recall,summarize,canvas,
// benchmark}_tools.rs, crates/swarm/src/tools.rs).
const REGISTERED = [
  "apply_patch", "benchmark_control", "benchmark_inspect", "benchmark_query",
  "browser_session", "canvas", "compact_context", "consult", "edit",
  "enter_plan_mode", "get_context_remaining", "glob", "goal_read", "grep",
  "process_exec", "project_memory", "question", "read", "recall_sessions",
  "router_probe", "skill_load", "summarize_paths", "todo",
  "update_plan", "view_image", "web_fetch", "web_search", "workspace_patch",
  "workspace_restore", "workspace_snapshot", "write",
  "grug_agent", "swarm_spawn", "swarm_apply", "swarm_channel",
];

describe("toolStyle — registered surface", () => {
  it("maps every registered tool to a real family (never the faint dot)", () => {
    const unclaimed = REGISTERED.filter((name) => toolStyle(name).family === "other");
    expect(unclaimed).toEqual([]);
  });

  it("gives every registered tool a glyph+hue combo unique to its action", () => {
    // The deliberate shares — same action, different surfaces/verbs:
    const ALLOWED_SHARES = new Set([
      "apply_patch|workspace_patch",       // the patch pair (same table row)
      "benchmark_inspect|benchmark_query", // read-only benchmark readers
      "grug_agent|swarm_spawn",            // both launch a delegated child
    ]);
    const seen = new Map();
    const dupes = [];
    for (const name of REGISTERED) {
      const { glyph, hueToken } = toolStyle(name);
      expect(glyph).toBeTruthy();
      expect(hueToken).toMatch(/^--tool-/);
      const combo = `${glyph} ${hueToken}`;
      if (seen.has(combo)) {
        const pair = [seen.get(combo), name].sort().join("|");
        if (!ALLOWED_SHARES.has(pair)) dupes.push(pair);
      }
      seen.set(combo, name);
    }
    expect(dupes).toEqual([]);
  });

  it("falls back to the faint dot for unknown names", () => {
    const fallback = { glyph: "dot", family: "other", modifier: "other", hueToken: "--faint" };
    expect(toolStyle("mystery_tool")).toEqual(fallback);
    expect(toolStyle("")).toEqual(fallback);
    expect(toolStyle(undefined)).toEqual(fallback);
  });
});

describe("mcpParts — wire-name decode", () => {
  it("splits the three __ segments", () => {
    expect(mcpParts("mcp__github__search")).toEqual({ server: "github", serverRaw: "github", tool: "search" });
  });

  it("renders underscore tokens as spaces", () => {
    expect(mcpParts("mcp__sequential_thinking__sequentialthinking")).toEqual({
      server: "sequential thinking",
      serverRaw: "sequential_thinking",
      tool: "sequentialthinking",
    });
  });

  it("dedups a tool token shared with the server across the seam", () => {
    expect(mcpParts("mcp__filesystem__filesystem_read_file")).toEqual({
      server: "filesystem",
      serverRaw: "filesystem",
      tool: "read file",
    });
  });

  it("returns null for malformed names", () => {
    expect(mcpParts("mcp__only_server")).toBeNull();
    expect(mcpParts("mcp__a__b__c")).toBeNull();
    expect(mcpParts("mcp__server__")).toBeNull();
    expect(mcpParts("process_exec")).toBeNull();
    expect(mcpParts("")).toBeNull();
  });
});

describe("mcpHueToken — per-server stability", () => {
  it("stays in the sub-palette and is stable across repeats", () => {
    for (const server of ["github", "filesystem", "sequential_thinking", "x", ""]) {
      const first = mcpHueToken(server);
      expect(first).toMatch(/^--tool-mcp-(9|\d)$/);
      for (let i = 0; i < 1000; i++) expect(mcpHueToken(server)).toBe(first);
    }
  });

  it("spreads distinct servers across more than two slots", () => {
    const servers = Array.from({ length: 30 }, (_, i) => `server-${i}`);
    const slots = new Set(servers.map(mcpHueToken));
    expect(slots.size).toBeGreaterThanOrEqual(5);
  });
});

describe("skillHueToken — per-skill stability", () => {
  it("stays in the sub-palette and is stable across repeats", () => {
    for (const skill of ["code-review", "ios-simulator-loop", "x", ""]) {
      const first = skillHueToken(skill);
      expect(first).toMatch(/^--tool-skill-(9|\d)$/);
      for (let i = 0; i < 1000; i++) expect(skillHueToken(skill)).toBe(first);
    }
  });

  it("spreads distinct skills across more than two slots", () => {
    const skills = Array.from({ length: 30 }, (_, i) => `skill-${i}`);
    const slots = new Set(skills.map(skillHueToken));
    expect(slots.size).toBeGreaterThanOrEqual(5);
  });
});

describe("toolStyle — skill identity (ZCode per-plugin parity)", () => {
  it("gives a skill_load row the loaded skill's own hue, not the shared family hue", () => {
    const style = toolStyle("skill_load", { name: "code-review" });
    expect(style.glyph).toBe("wand");
    expect(style.family).toBe("skill");
    expect(style.hueToken).toBe(skillHueToken("code-review"));
    expect(style.modifier).toBe(skillHueToken("code-review").replace("--tool-", ""));
    expect(style.skillName).toBe("code-review");
  });

  it("keeps two different skills distinguishable inside one transcript", () => {
    // The whole point of the per-skill hue: an operator scanning the
    // transcript can tell two skill loads apart without reading either name.
    expect(toolStyle("skill_load", { name: "code-review" }).hueToken)
      .not.toBe(toolStyle("skill_load", { name: "design-review" }).hueToken);
  });

  it("falls back to the plain family hue for a nameless or argument-less call", () => {
    // A legacy persisted row with no args must still render — it just cannot
    // claim a per-skill identity it does not have.
    expect(toolStyle("skill_load").hueToken).toBe("--tool-skill");
    expect(toolStyle("skill_load", {}).hueToken).toBe("--tool-skill");
    expect(toolStyle("skill_load").skillName).toBeFalsy();
  });

  it("leaves every non-skill tool's identity untouched", () => {
    expect(toolStyle("read", { name: "code-review" }).hueToken).toBe("--tool-read");
    expect(toolStyle("mcp__github__search_repos", { name: "x" }).family).toBe("mcp");
  });
});

describe("toolStyle — MCP identity", () => {
  it("brands well-formed MCP tools with the plug glyph and the hashed hue", () => {
    const style = toolStyle("mcp__github__search_repos");
    expect(style.glyph).toBe("plug");
    expect(style.family).toBe("mcp");
    expect(style.hueToken).toBe(mcpHueToken("github"));
    expect(style.server).toBe("github");
    expect(style.tool).toBe("search repos");
  });
});
