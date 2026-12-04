// Per-tool visual identity: every tool row declares
// what it is at a glance — a glyph and a family hue — instead of a uniform
// status glyph. Shape + hue are IDENTITY; status stays orthogonal (failed
// rows keep their red ✗, running rows their accent spinner) so the state
// signal never competes with the kind signal. The shape table is a
// per-tool renderer/icon registry; the hue channel is
// OxAgent-specific (color stays status-only elsewhere), with the
// one per-entity mechanism upstream does have — a hash-derived palette —
// ported for MCP servers (subagentColors.ts: hash*31 % N).
//
// Pure module: no DOM, no state — renderers compose the returned parts into
// markup, and the tests pin the whole surface.

// Glyph per tool. A glyph+hue COMBO is unique per registered name (two tools
// may share a glyph when their hues differ — the combo is what the eye
// reads); only the two swarm launchers share both, deliberately: they are
// the same action from different surfaces.
const GLYPHS = {
  process_exec: "terminal",
  read: "eye",
  grep: "search",
  glob: "folder",
  view_image: "png",
  edit: "diff",
  write: "file",
  workspace_patch: "swap",
  apply_patch: "swap",
  skill_load: "wand",
  todo: "checklist",
  update_plan: "target",
  enter_plan_mode: "shield",
  goal_read: "pin",
  web_fetch: "globe",
  web_search: "external",
  browser_session: "camera",
  canvas: "html",
  question: "chat",
  project_memory: "brain",
  recall_sessions: "chat",
  summarize_paths: "compress",
  workspace_snapshot: "fork",
  workspace_restore: "refresh",
  grug_agent: "swarm",
  swarm_spawn: "swarm",
  swarm_apply: "swap",
  swarm_channel: "chat",
  consult: "brain",
  benchmark_control: "gauge",
  benchmark_inspect: "csv",
  benchmark_query: "csv",
  router_probe: "command",
  get_context_remaining: "gauge",
  compact_context: "compress",
};

// Hue token per family — one token per column of the identity table, defined
// in BOTH theme palettes (styles.css) and contrast-pinned by theme.test.js.
// Unregistered tools fall back to the faint dot: visible, honest, free.
const HUES = {
  process_exec: "--tool-exec",
  read: "--tool-read",
  grep: "--tool-grep",
  glob: "--tool-glob",
  view_image: "--tool-media",
  edit: "--tool-edit",
  write: "--tool-write",
  workspace_patch: "--tool-patch",
  apply_patch: "--tool-patch",
  skill_load: "--tool-skill",
  todo: "--tool-plan",
  update_plan: "--tool-plan",
  enter_plan_mode: "--tool-plan",
  goal_read: "--tool-plan",
  web_fetch: "--tool-web",
  web_search: "--tool-web",
  browser_session: "--tool-web",
  canvas: "--tool-canvas",
  question: "--tool-ask",
  project_memory: "--tool-memory",
  recall_sessions: "--tool-memory",
  summarize_paths: "--tool-memory",
  workspace_snapshot: "--tool-checkpoint",
  workspace_restore: "--tool-checkpoint",
  grug_agent: "--tool-swarm",
  swarm_spawn: "--tool-swarm",
  swarm_apply: "--tool-swarm",
  swarm_channel: "--tool-swarm",
  consult: "--tool-swarm",
  benchmark_control: "--tool-bench",
  benchmark_inspect: "--tool-bench",
  benchmark_query: "--tool-bench",
  router_probe: "--tool-bench",
  get_context_remaining: "--tool-context",
  compact_context: "--tool-context",
};

// Per-entity sub-palettes: a name hashes to one of ten slots so every MCP
// server and every skill owns a stable, distinguishable hue across sessions
// (a djb-like `hash * 31` roll, widened to 10 slots — ported from ZCode's
// per-plugin identity in official-plugin-definitions.ts, where every official
// plugin carries its own icon).
const ENTITY_HUE_SLOTS = 10;

/// The shared roll. One implementation so a server and a skill can never
/// drift into different hashing; only the token prefix differs.
function entityHueToken(prefix, name) {
  let hash = 0;
  for (const ch of String(name || "")) {
    hash = ((hash * 31 + ch.charCodeAt(0)) >>> 0);
  }
  return `--tool-${prefix}-${hash % ENTITY_HUE_SLOTS}`;
}

export function mcpHueToken(server) {
  return entityHueToken("mcp", server);
}

/// A skill's own hue. Skills ship no icon assets of their own, so the identity
/// the transcript can honestly give one is its name in a stable per-skill hue —
/// the same trick MCP servers get, and the same name-determines-hue stability
/// that lets a PERSISTED row be reconstructed without consulting the live
/// skill catalog.
export function skillHueToken(skill) {
  return entityHueToken("skill", skill);
}

/// Decode `mcp__<server>__<tool>`: exactly
/// three `__`-separated segments. A leading tool token repeated as the
/// server's trailing token is one name split across the seam
/// (`filesystem` + `filesystem_read_file` → "filesystem · read file") —
/// render each part with spaces; the raw name stays in the row's badge/title.
/// Returns null for anything that isn't a well-formed MCP name.
export function mcpParts(name) {
  const raw = String(name || "");
  if (!raw.startsWith("mcp__")) return null;
  const segments = raw.split("__");
  if (segments.length !== 3) return null;
  const [, serverSegment, toolSegment] = segments;
  const serverTokens = serverSegment.split("_").filter(Boolean);
  const toolTokens = toolSegment.split("_").filter(Boolean);
  if (!serverTokens.length || !toolTokens.length) return null;
  if (toolTokens[0] === serverTokens[serverTokens.length - 1]) toolTokens.shift();
  if (!toolTokens.length) toolTokens.push(...serverSegment.split("_").filter(Boolean));
  return {
    server: serverTokens.join(" "),
    serverRaw: serverSegment,
    tool: toolTokens.join(" "),
  };
}

/// The identity for one tool row: a glyph (icon name), a family label, a
/// modifier (the tc-id-- class suffix carrying the family's hue rule), and a
/// hue token (defined in both palettes). Unknown names get the faint dot —
/// an unregistered tool must still render, just without claiming a family.
///
/// `args` is optional and only read for tools whose identity is per-CALL
/// rather than per-tool: `skill_load` rows take the hue of the skill they
/// loaded, so two skill loads in one transcript are told apart by color. A
/// call with no usable name falls back to the plain family hue — a legacy
/// persisted row must still render, it just cannot claim an identity it
/// carries no evidence for.
export function toolStyle(name, args) {
  const raw = String(name || "tool");
  const mcp = mcpParts(raw);
  if (mcp) {
    const hueToken = mcpHueToken(mcp.serverRaw);
    return {
      glyph: "plug",
      family: "mcp",
      modifier: hueToken.replace("--tool-", ""),
      hueToken,
      server: mcp.server,
      tool: mcp.tool,
    };
  }
  const skillName = raw === "skill_load" ? String(args?.name ?? "").trim() : "";
  if (skillName) {
    const skillToken = skillHueToken(skillName);
    return {
      glyph: GLYPHS[raw],
      family: "skill",
      modifier: skillToken.replace("--tool-", ""),
      hueToken: skillToken,
      skillName,
    };
  }
  const hueToken = HUES[raw] ?? "--faint";
  const known = hueToken !== "--faint";
  return {
    glyph: GLYPHS[raw] ?? "dot",
    family: known ? hueToken.replace("--tool-", "") : "other",
    modifier: known ? hueToken.replace("--tool-", "") : "other",
    hueToken,
  };
}
