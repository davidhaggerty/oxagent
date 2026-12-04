// Restrained inline-SVG icon system. One source of truth for every icon in the
// app — no emoji, no icon-font dependency. Each icon is a single-path SVG that
// inherits `currentColor` and the surrounding `font-size` via `width/height:
// 1em`, so it themes for free (dark/light) and sizes with the text it sits in.
//
// Usage: `icon("chat")` → `<svg class="icon" …>…</svg>`. Wrap in a sized
// container (the activity-rail buttons, badges, etc.) or let it inherit.
//
// Strokes use `currentColor` at a consistent 1.6 weight; fills use
// `currentColor` at reduced opacity where a fill reads better than a stroke
// (folder, file). All paths are hand-tuned to a 24×24 viewBox.

const ICONS = {
  // Speech bubble — the Chat destination.
  chat: '<path d="M5 4h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H9l-4 3v-3H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z"/>',
  // Magnifier — the sidebar's thread-search affordance (⌘K).
  search: '<circle cx="11" cy="11" r="6.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M15.9 15.9L20 20" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>',
  // Bar chart — the Benchmarks destination.
  "chart-bar": '<rect x="4" y="11" width="4" height="9" rx="1"/><rect x="10" y="6" width="4" height="14" rx="1"/><rect x="16" y="14" width="4" height="6" rx="1"/>',
  // Line chart (trending up) — the Analytics destination.
  "chart-line": '<path d="M4 4v15a1 1 0 0 0 1 1h15" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M7 14l4-4 3 3 5-6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Folder — the Explorer + project actions.
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/>',
  // File — the Explorer tree leaf.
  file: '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill-opacity="0.5"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>',
  // Lock — locked benchmark definitions.
  lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // Rocket — launch actions. Filled body + window + chunky fins (the old
  // stroke-whisker fins vanished below 16px and left a shapeless blob).
  rocket: '<path d="M12 2.6c2.6 1.8 4.1 4.7 4.1 8.3 0 1.6-.3 3-.8 4.4H8.7c-.5-1.4-.8-2.8-.8-4.4 0-3.6 1.5-6.5 4.1-8.3z" fill-opacity="0.9"/><path d="M8.9 12.2c-1.3.3-2.4 1-3.2 2l-1.6 2.1 4.1-.8M15.1 12.2c1.3.3 2.4 1 3.2 2l1.6 2.1-4.1-.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/><path d="M10.2 15.3h3.6l-.7 2h-2.2z"/><circle cx="12" cy="9.3" r="1.7" fill="var(--bg, #08090b)"/>',
  // Sliders — the settings trigger (DeepSeek-style personalization mark: two
  // tracks with knobs, cleaner than the old gear path).
  settings: '<path d="M3 7h12M19 7h2M3 17h4M11 17h10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><circle cx="17" cy="7" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="7" cy="17" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // Horizontal three-dots — overflow / more-actions menu.
  "more-horizontal": '<circle cx="5" cy="12" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="19" cy="12" r="1.6"/>',
  // Refresh — circular arrow, for tree/app refresh.
  refresh: '<path d="M19 12a7 7 0 1 1-2-4.9" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M19 4v4h-4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Left arrow — back / collapse-direction affordances.
  "arrow-left": '<path d="M15 5l-7 7 7 7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Up arrow — jump-to-oldest affordance (the transcript's ↑ pill).
  "arrow-up": '<path d="M12 19V6M6 12l6-6 6 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Down arrow — jump-to-latest / skip-to-bottom affordance.
  "arrow-down": '<path d="M12 5v13M6 12l6 6 6-6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Sidebar / docked nav — expand affordance on the collapsed activity rail.
  sidebar: '<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M9.5 4v16" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // Caret right — collapsed disclosure (rotated via CSS when expanded).
  "caret-right": '<path d="M9 6l6 6-6 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Plus — "new thread in this project" affordance on a project-group header.
  plus: '<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
  // Pin (outline) — unpinned project toggle.
  pin: '<path d="M9 4h6l-1 5 3 3v2H7v-2l3-3-1-5z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M12 14v6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Pin (filled) — pinned project toggle.
  "pin-filled": '<path d="M9 4h6l-1 5 3 3v2H7v-2l3-3-1-5z"/><path d="M12 14v6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Swarm / hive — the swarm-children badge on a parent thread card.
  swarm: '<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><path d="M12 3v18M4 7.5l8 4.5 8-4.5M4 16.5l8-4.5 8 4.5" fill="none" stroke="currentColor" stroke-width="1.2"/>',
  // Orbit — the Autonomous composer control: the session running on its own
  // orbit (unattended, keep-going) with a satellite standing in for the
  // failover roster riding alongside.
  orbit: '<circle cx="12" cy="12" r="2.1"/><ellipse cx="12" cy="12" rx="8.6" ry="3.4" fill="none" stroke="currentColor" stroke-width="1.5" transform="rotate(-28 12 12)"/><circle cx="19.7" cy="9.3" r="1.7"/>',
  // Git-fork shape — the thread-list fork-lineage chip and any future fork
  // affordance. Three nodes: source and fork on top, the shared transcript
  // converging below.
  fork: '<circle cx="6" cy="5" r="2.1" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="18" cy="5" r="2.1" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="12" cy="19" r="2.1" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M6 7.1v.9a3 3 0 0 0 3 3h6a3 3 0 0 0 3-3v-.9M12 11v5.9" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Plug — MCP (Model Context Protocol) tool rows: an external server's tool
  // plugged into the catalog. Two prongs, a filled body, the cord down.
  plug: '<path d="M9 3v4M15 3v4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M6.5 7h11v3.2a5.5 5.5 0 0 1-11 0V7z" fill-opacity="0.45" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><path d="M12 15.8V21" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Wand — Agent Skills (skill_load): the wand stroke with a four-point
  // sparkle off its tip, the load-a-skill moment.
  wand: '<path d="M4.5 19.5L13.6 10.4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M17.5 3.2l1 2.3 2.3 1-2.3 1-1 2.3-1-2.3-2.3-1 2.3-1 1-2.3z" fill-opacity="0.9"/>',
  // Terminal — the docked PTY panel toggle. A prompt-ish chevron + cursor line.
  terminal: '<path d="M4 5h16a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M7 9l3 3-3 3M13 15h4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Phone — Pair a Device (the phone-scans-the-QR flow). A smartphone outline
  // with a speaker notch line, stroked to sit with the other 1.6-weight marks.
  phone: '<rect x="7" y="2.5" width="10" height="19" rx="2.2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10.5 18.2h3" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Globe — the Canvas browser-tab kind (a live dev-server pane) and any
  // future web-facing affordance.
  globe: '<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M3.5 12h17M12 3.5c2.5 2.3 3.8 5.2 3.8 8.5s-1.3 6.2-3.8 8.5c-2.5-2.3-3.8-5.2-3.8-8.5S9.5 5.8 12 3.5z" fill="none" stroke="currentColor" stroke-width="1.3"/>',
  // Camera — the Canvas browser pane's Screenshot→agent affordance.
  camera: '<path d="M8.5 6.5l1.2-1.8h4.6l1.2 1.8H19a1.5 1.5 0 0 1 1.5 1.5v9A1.5 1.5 0 0 1 19 18.5H5A1.5 1.5 0 0 1 3.5 17V8A1.5 1.5 0 0 1 5 6.5h3.5z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><circle cx="12" cy="12.2" r="3.2" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // Arrow right — submit/go affordance (the Canvas URL bar's Go button).
  "arrow-right": '<path d="M4.5 12h14" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M13 6.5l5.5 5.5-5.5 5.5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>',
  // External — "open externally" (Open in Browser / Reveal File). An arrow
  // leaving a box.
  external: '<path d="M14 5h5v5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M19 5l-8 8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M19 14.5V18a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 18V7a1.5 1.5 0 0 1 1.5-1.5H10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Command Center — the cross-session in-flight surface. A pulse inside a
  // ring: live activity, at a glance.
  command: '<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M7 12h3l1.5-3.5 2.5 7L15.5 12h2.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Composer mention glyphs, ported from ZCode's prompt-mention icon set
  // (packages/ui/src/mentions/nodes/mentionIconDom.ts). A skill is the wand and
  // its sparkles; a command is the rounded square with a slash through it. Both
  // are stroke glyphs at 1.5 with round caps/joins, so they sit on the same
  // optical weight as ZCode's — the previous rocket read as a filled badge at
  // 13px and was the wrong shape entirely.
  "wand-sparkles": '<path d="m21.64 3.64-1.28-1.28a1.21 1.21 0 0 0-1.72 0L2.36 18.64a1.21 1.21 0 0 0 0 1.72l1.28 1.28a1.2 1.2 0 0 0 1.72 0L21.64 5.36a1.2 1.2 0 0 0 0-1.72" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="m14 7 3 3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M5 6v4M19 14v4M10 2v2M11 3H9" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M7 8H3M21 16h-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
  "square-slash": '<path d="M21 5v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2Z" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="m9 15 6-6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
  "goal-flag": '<path d="M12 13V2l8 4-8 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="M20.561 10.222a9 9 0 1 1-12.55-5.29" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M8.002 9.997a5 5 0 1 0 8.9 2.02" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
  "compact-lines": '<path d="M15 12h-5M15 8h-5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M19 17V5a2 2 0 0 0-2-2H4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
  // Pause — operator pause on a Command Center run card.
  pause: '<rect x="7" y="5.5" width="3.4" height="13" rx="1.2"/><rect x="13.6" y="5.5" width="3.4" height="13" rx="1.2"/>',
  // Play (resume) — operator resume on a paused Command Center run card.
  play: '<path d="M8.5 5.5l10 6.5-10 6.5z" stroke-linejoin="round"/>',
  // Context usage — a donut progress ring (the icon twin of the breakdown
  // window's donut): a dim full circle (the window) with a bright 270° arc
  // (used) sweeping clockwise from 12 o'clock. Reads as "how full is the
  // window" at 1em where the old needle dial read as an umbrella, and stays
  // distinct from the Command Center's ring (that one carries a heartbeat).
  gauge: '<circle cx="12" cy="12" r="8.4" fill="none" stroke="currentColor" stroke-width="1.7" stroke-opacity="0.38"/><path d="M12 3.6a8.4 8.4 0 1 1-8.4 8.4" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>',
  // Close (×) — modal/panel dismiss; also the failed-state cross in tool
  // rows, task chips, and comparison cells.
  back: '<path d="M14.5 5.5L8 12l6.5 6.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
  close: '<path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
  // Check — the passed/ok state in tool rows, task chips, comparison cells,
  // and the wizard's selected-model card. Weighted like `close`/`plus`.
  check: '<path d="M5 12.8l4.4 4.4L19 7.4" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
  // Copy — the failed-row error-copy affordance: two offset cards,
  // the back one cropped, echoing every clipboard glyph convention.
  copy: '<rect x="8.5" y="8.5" width="11" height="11" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M5.5 15H5a1.5 1.5 0 0 1-1.5-1.5v-8A1.5 1.5 0 0 1 5 4h8a1.5 1.5 0 0 1 1.5 1.5v.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Warning — alert triangles (error banners, gateway-down, confirm dialogs,
  // failed-message glyphs). Stroke triangle + dot-and-stem exclamation.
  warning: '<path d="M12 4.1L21 19.6H3L12 4.1z" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/><path d="M12 10v4.1" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/><circle cx="12" cy="17.1" r="1.15"/>',
  // Stop — the abort affordance on Stop buttons (family with pause/play).
  stop: '<rect x="6.4" y="6.4" width="11.2" height="11.2" rx="2.2"/>',
  // Caret up / down — disclosure and reorder affordances (rotate the
  // caret-right chevron a quarter turn; same 1.6 stroke).
  "caret-up": '<path d="M6 14.8l6-6 6 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  "caret-down": '<path d="M6 9.2l6 6 6-6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Status dot — the Ready/Offline health pip on provider cards. Filled so it
  // reads as a lamp, sized down a notch by its slots (it must not compete
  // with the text it prefixes).
  dot: '<circle cx="12" cy="12" r="4.5"/>',
  // Thumb up / down — the message-rating control. Two filled shapes (cuff +
  // hand): filled reads at the 12px rating-button size where an outline
  // hand would smudge; the thumb is drawn thick enough to survive 1em.
  "thumb-up": '<path d="M2.9 10.8h4.1v9.7H4.6a1.7 1.7 0 0 1-1.7-1.7v-6.3a1.7 1.7 0 0 1 1.7-1.7z"/><path d="M8.1 10.8l2.6-5.6a1.26 1.26 0 0 1 2.45.55l-.7 3.45h4.75a2.05 2.05 0 0 1 2.02 2.4l-.8 5.55a2.55 2.55 0 0 1-2.52 3.25H8.1z"/>',
  "thumb-down": '<path d="M2.9 13.2h4.1v-9.7H4.6a1.7 1.7 0 0 0-1.7 1.7v6.3a1.7 1.7 0 0 0 1.7 1.7z"/><path d="M8.1 13.2l2.6 5.6a1.26 1.26 0 0 0 2.45-.55l-.7-3.45h4.75a2.05 2.05 0 0 0 2.02-2.4l-.8-5.55a2.55 2.55 0 0 0-2.52-3.25H8.1z"/>',
  // Eraser — clear scrollback / clear output. Distinct from refresh (reload).
  eraser: '<path d="M15 4l5 5-8 8H6l-3-3a2 2 0 0 1 0-3l9-9a2 2 0 0 1 3 0z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M9 9l6 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M12 21h8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Composer control glyphs: the permission pill (shield), the thinking
  // picker (brain), and the popover chevron.
  shield: '<path d="M12 3l7 2.8v5.1c0 4.6-3 8.2-7 10.1-4-1.9-7-5.5-7-10.1V5.8z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>',
  // Two lobes with a shared midline. Drawn at a stroke weight that survives the
  // smallest place this glyph appears (the role mark at ~13px), where the
  // hairlines of a 1.5 stroke collapsed into a pair of parentheses.
  brain: '<path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
  mic: '<rect x="9.3" y="3" width="5.4" height="10.6" rx="2.7" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M5.9 11.4a6.1 6.1 0 0 0 12.2 0" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M12 17.5v3.3" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  "chevron-down": '<path d="M6.5 9.5l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
  // Sweep controls for the transcript's keyed disclosures (expand-all /
  // collapse-all): a pair of chevrons pointing apart (unfold) or together
  // (fold). Same 1.8 stroke as the single chevron so the three read as one
  // family at header-button size.
  "unfold-all": '<path d="M6.5 8.25l5.5-5.5 5.5 5.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M6.5 15.75l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
  "fold-all": '<path d="M6.5 3.75l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M6.5 14.75l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
  // ── Filetype glyphs (the @-mention picker, future file surfaces) ──────
  // All share the stroked file outline; the inner mark distinguishes the
  // category (markdown, code, data, config, image, plain text). Per-language
  // logos would fight the single-path restraint — category marks scale.
  "file-md": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M8.5 17v-4.5l2 2 2-2V17" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="M15 13v3.2M13.9 15.4l1.1 1.3 1.1-1.3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
  "file-code": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M9.8 12.5l-1.8 2 1.8 2M14.2 12.5l1.8 2-1.8 2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
  "file-data": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><rect x="8.5" y="11.5" width="7" height="6.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/><path d="M8.5 14.75h7M12 11.5v6.5" fill="none" stroke="currentColor" stroke-width="1.5"/>',
  "file-config": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M12 11.5v6M9.4 13l5.2 3M14.6 13l-5.2 3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
  "file-img": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><rect x="8.5" y="11" width="7" height="6.5" rx="1" fill="none" stroke="currentColor" stroke-width="1.5"/><circle cx="10.6" cy="13" r="0.9"/><path d="M9 17l2-2 1.5 1.5 1.7-2 1.8 2.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
  "file-text": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M9 12h6M9 14.75h6M9 17.5h4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
  "file-plus": '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M12 11.6v6.4M8.8 14.8h6.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',

  // Target — the `/goal` command. Concentric rings around a centre dot: the
  // objective the session is pinned to. This is the glyph the slash palette
  // amble is built around, so it reads at 15px as three distinct rings.
  target: '<circle cx="12" cy="12" r="8.4" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="12" cy="12" r="4.2" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="12" cy="12" r="1.3"/>',
  // Checklist — a plan. Three task boxes on a rail (+ the plan-list surfaces).
  checklist: '<rect x="3.6" y="4.4" width="4.4" height="4.4" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.5"/><rect x="3.6" y="9.8" width="4.4" height="4.4" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.5"/><rect x="3.6" y="15.2" width="4.4" height="4.4" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M11 6.6h9.4M11 12h9.4M11 17.4h6.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Compress — the `/compact` command. Two arrows converging on the centre
  // line: older history pulled down into a summary.
  compress: '<path d="M8.2 4.6L12 8.4l3.8-3.8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M8.2 19.4L12 15.6l3.8 3.8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.4 12h15.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Swap — the `/model` command. Opposed arrows: the "switch this session's
  // agent" motion.
  swap: '<path d="M4.4 8.8h14.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M15.4 5.6L18.8 8.8l-3.4 3.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M19.6 15.2H5.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M8.6 18.4L5.2 15.2l3.4-3.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
  // Grip — the subagent order handle. Two columns of three dots: the universal
  // "drag me to sort" affordance, legible at the row's 12px face.
  drag: '<g fill="currentColor"><circle cx="9.2" cy="6.6" r="1.5"/><circle cx="9.2" cy="12" r="1.5"/><circle cx="9.2" cy="17.4" r="1.5"/><circle cx="15" cy="6.6" r="1.5"/><circle cx="15" cy="12" r="1.5"/><circle cx="15" cy="17.4" r="1.5"/></g>',
  // Eye — the watching chip (render/watching.js): another client has this
  // thread open. Outline eye + filled pupil, legible at the chip's 11px.
  eye: '<path d="M2.6 12C4.3 8.4 7.9 5.9 12 5.9s7.7 2.5 9.4 6.1c-1.7 3.6-5.3 6.1-9.4 6.1S4.3 15.6 2.6 12z" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="12" cy="12" r="2.7"/>',

  // ── UI-refresh glyph pass (desktop-ui-refresh design §6) — same family ──
  // Git branch — branch surfaces (Review summary, future branch pickers).
  // Slots: the trunk rail (vertical line), two node circles, the branch
  // elbow leaving the trunk for the lower node.
  "git-branch": '<path d="M6.5 8.2v7.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><circle cx="6.5" cy="5.6" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="6.5" cy="18.4" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="17.5" cy="7.5" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M17.5 9.9v.6a4 4 0 0 1-4 4h-3.4a4 4 0 0 0-3.6 2.3" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Diff — the Review panel type. Slots: the file outline + folded corner,
  // a minus and a plus stacked in the body (removed then added lines).
  diff: '<path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M14 3v5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M8.8 11h4.8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M11.2 14v4.6M8.9 16.3h4.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Two panes side by side — the benchmark task comparison (one column per
  // run that ran the task). Slots: the outer frame and the divider rail
  // between the panes.
  columns: '<rect x="3" y="4.5" width="18" height="15" rx="2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M12 4.5v15" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // Chevrons — the side dock's handle, one per direction. The glyph states
  // where the panel goes when clicked (left = pull it in, right = push it
  // out), so the same button flips with the state instead of repeating a
  // static layout rectangle that reads the same open or closed.
  "chevrons-left": '<path d="M13 5.5l-6.5 6.5 6.5 6.5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/><path d="M19.5 5.5L13 12l6.5 6.5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>',
  "chevrons-right": '<path d="M11 5.5l6.5 6.5-6.5 6.5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.5 5.5L11 12l-6.5 6.5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>',
  // Message plus — a new side conversation (future launcher entry; shipped
  // with the pass so the launcher never needs a placeholder). Slots: the
  // `chat` speech bubble + a corner plus at the bubble's shoulder.
  "message-plus": '<path d="M8.2 17.2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v9.2a2 2 0 0 1-2 2h-5.4L8.2 20v-2.8z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M12 7.4v6M9 10.4h6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
  // Git commit — commit affordances (future Changes HUD). Slots: the
  // history line passing through a node circle, flat endcaps.
  "git-commit": '<path d="M3.4 12h5.9M14.7 12h5.9" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><circle cx="12" cy="12" r="2.7" fill="none" stroke="currentColor" stroke-width="1.6"/>',
  // List check — the Progress HUD goal line / future plan surfaces. Same
  // rows-on-a-rail skeleton as `checklist`, but the leading boxes read as
  // filled checks (✔ marks), distinct from empty task boxes.
  "list-check": '<path d="M4 5.6l1.5 1.5L8.2 4.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M4 12.1l1.5 1.5 2.7-2.7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M4 18.6l1.5 1.5 2.7-2.7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M11.6 6.4h8.8M11.6 12.8h8.8M11.6 19.2h5.8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
};

/// Extension → icon name for file-type glyphs. Category marks, not
/// per-language logos (see the glyph comments above) — the picker wants
/// ".py vs .csv vs .md" to read at 1em, and three dozen brand glyphs
/// wouldn't. Unknown extensions fall back to the generic `file` icon.
const FILE_ICON_BY_EXTENSION = {
  md: "file-md", markdown: "file-md",
  txt: "file-text", text: "file-text", rst: "file-text", log: "file-text", pdf: "file-text",
  csv: "file-data", tsv: "file-data", json: "file-data", yaml: "file-data", yml: "file-data",
  sql: "file-data", db: "file-data",
  toml: "file-config", ini: "file-config", conf: "file-config", cfg: "file-config",
  env: "file-config", properties: "file-config",
  rs: "file-code", py: "file-code", js: "file-code", mjs: "file-code", cjs: "file-code",
  ts: "file-code", tsx: "file-code", jsx: "file-code", go: "file-code", java: "file-code",
  c: "file-code", h: "file-code", cpp: "file-code", hpp: "file-code", cc: "file-code",
  rb: "file-code", php: "file-code", swift: "file-code", kt: "file-code", lua: "file-code",
  scala: "file-code", dart: "file-code",
  html: "file-code", htm: "file-code", css: "file-code", scss: "file-code", less: "file-code",
  sh: "terminal", bash: "terminal", zsh: "terminal", fish: "terminal",
  png: "file-img", jpg: "file-img", jpeg: "file-img", gif: "file-img", webp: "file-img",
  bmp: "file-img", svg: "file-img", tif: "file-img", tiff: "file-img", ico: "file-img",
  lock: "lock",
};

/// Resolve the filetype icon for a path (workspace-relative or bare name).
/// Falls back to the generic `file` glyph for unknown/missing extensions.
export function fileIconNameForPath(path) {
  const ext = String(path ?? "").split(".").pop()?.toLowerCase() ?? "";
  return FILE_ICON_BY_EXTENSION[ext] || "file";
}

/// The color-tint category a path's glyph carries (`icon-cat--<category>` in
/// styles.css). Derived from the same extension map as the glyph so the two
/// can never disagree; text/generic/lock stay currentColor on purpose —
/// tinting every glyph would be tinting none.
export function iconCategoryForPath(path) {
  switch (fileIconNameForPath(path)) {
    case "file-md": return "md";
    case "file-code": return "code";
    case "file-data": return "data";
    case "file-img": return "img";
    case "file-config": return "config";
    case "terminal": return "terminal";
    default: return "generic";
  }
}

/// Markdown paths get the one accent tint in the picker — the @-mention
/// surface's `/goal` document flow starts with an .md, so it earns the color.
export function isMarkdownPath(path) {
  const ext = String(path ?? "").split(".").pop()?.toLowerCase() ?? "";
  return ext === "md" || ext === "markdown";
}

/// Render an inline SVG icon by name. The SVG scales with the surrounding
/// font-size (1em × 1em) and paints with `currentColor`, so it inherits the
/// text color and themes automatically. Returns an empty string for unknown
/// names (fail-soft rather than throwing in a render path).
export function icon(name) {
  const inner = ICONS[name];
  if (!inner) return "";
  return `<svg class="icon" viewBox="0 0 24 24" width="1em" height="1em" fill="currentColor" aria-hidden="true" focusable="false">${inner}</svg>`;
}

/// The one activity glyph — the lasso. Markup is an empty span; the entire
/// glyph (faint rope-track ring + comet sweep circling it) is painted in CSS
/// on `.loading-spinner`, so the wrapper stays a one-node shape that morphdom
/// can keep alive across phase flips (the CSS animation never restarts). A
/// label makes it an announced status (`role="status"`); no label makes it
/// decorative (`aria-hidden`) for slots whose surrounding row already carries
/// the semantics. Lives here (not a render module) so every surface imports
/// it from the same leaf with no import cycles.
export function loadingSpinner(label = null) {
  const a11y = label ? `role="status" aria-label="${label}"` : 'aria-hidden="true"';
  return `<span class="loading-spinner" ${a11y}></span>`;
}
