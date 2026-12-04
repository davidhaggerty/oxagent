// Project Explorer render — the side panel's Explorer tab (tree + file
// viewer), the diff viewer, and the activity stream.
//
// This module renders from `state.projectTree`, `state.projectFileCache`,
// `state.projectDiffCache`, and the per-session workspace. It owns no state —
// every function is a pure HTML-string builder over the live state singleton,
// diffed into the DOM by morphdom.
//
// The Explorer is a side-panel TAB (state/side-panel.js): the tree block and
// the file viewer share one tab — clicking a file fills the viewer beneath it.

import { state, esc, formatBytes } from "../state.js";
import { fileIconNameForPath, iconCategoryForPath, icon as svgIcon } from "../lib/icons.js";
import { highlightedLinesWithReport } from "../lib/highlight-lines.js";
import { highlightCode, renderMarkdown } from "../lib/markdown.js";
import { parseDiff, countDiffLines } from "../lib/diff.js";
import { isMissingPathError, projectDiffCacheKey, reviewDiffScope } from "../state/project-diff.js";
import { recentlyChangedFiles, recordedDiffForPath } from "../state/changed-files.js";

/* ─── Sidebar tree ─── */

// Render the project explorer tree — the Explorer tab's tree block. Returns
// an HTML string.
export function renderExplorerTree() {
  if (!state.selectedSessionId) {
    return `<div class="explorer-empty"><p>Select a session to browse its project.</p></div>`;
  }
  if (state.projectTreeLoading) {
    return `<div class="explorer-empty"><p><span class="spinner"></span> Loading project tree…</p></div>`;
  }
  if (state.projectTreeError) {
    return `<div class="explorer-empty explorer-error"><p>${esc(state.projectTreeError)}</p>
      <button type="button" data-action="refresh-project-tree">Retry</button></div>`;
  }
  const tree = state.projectTree;
  if (!tree || (!tree.entries?.length && !tree.dirs?.length)) {
    return `<div class="explorer-empty"><p>No files in this project.</p></div>`;
  }
  // Flatten tree entries into a list. Each entry has name, path, kind, and status.
  const entries = tree.entries || tree.dirs || [];
  if (!entries.length) {
    return `<div class="explorer-empty"><p>Empty directory.</p></div>`;
  }
  // Recursively flatten: root entries first, then for each expanded directory,
  // its cached children (indented by depth). A directory whose children haven't
  // loaded yet (expanded but missing from the cache) renders a "Loading…" row.
  const rows = [];
  const visited = new Set();
  for (const entry of entries) flattenTreeEntry(entry, 0, rows, visited);
  return `<div class="explorer-tree" role="tree" aria-label="Project files">${rows.join("")}</div>`;
}

/// Append a tree entry (and its expanded children, recursively) to `rows`.
/// `depth` drives the left indentation so nested entries read as a hierarchy.
/// Children come from the per-directory cache (state.projectTreeChildren),
/// lazy-loaded on expand. A directory expanded without cached children shows a
/// "Loading…" placeholder beneath it until the fetch lands.
///
/// `visited` guards against symlink cycles / duplicate paths in gateway data:
/// if a path repeats (a child whose path matches an ancestor's), it's skipped
/// instead of recursing until the stack overflows. A depth cap (32) is a
/// belt-and-suspenders guard against pathological nesting.
const MAX_TREE_DEPTH = 32;
function flattenTreeEntry(entry, depth, rows, visited) {
  // Cycle / duplicate guard: skip a path we've already rendered this pass.
  if (visited.has(entry.path)) return;
  visited.add(entry.path);
  rows.push(renderTreeEntry(entry, depth));
  const isDir = entry.kind === "dir";
  if (!isDir) return;
  if (depth >= MAX_TREE_DEPTH) return;
  const expanded = state.explorerExpanded?.has?.(entry.path);
  if (!expanded) return;
  const cached = state.projectTreeChildren?.[entry.path];
  if (!cached) {
    // Expanded but not yet fetched — show a loading placeholder indented one
    // level deeper than the directory itself.
    rows.push(renderTreeLoadingRow(depth + 1));
    return;
  }
  if (cached.error) {
    rows.push(renderTreeErrorRow(cached.error, depth + 1));
    return;
  }
  if (Array.isArray(cached) && cached.length) {
    for (const child of cached) flattenTreeEntry(child, depth + 1, rows, visited);
  } else {
    // Expanded + fetched + empty — show an "Empty" placeholder so the user
    // knows the directory is genuinely empty, not silently failed to load.
    rows.push(renderTreeEmptyRow(depth + 1));
  }
}

function renderTreeEmptyRow(depth) {
  const indent = 12 + depth * 14;
  return `<div class="explorer-entry explorer-entry--empty" role="treeitem" aria-level="${depth + 1}">
    <button type="button" class="explorer-entry-btn" style="padding-left:${indent}px" disabled>
      <span class="explorer-entry-name">Empty</span>
    </button>
  </div>`;
}

function renderTreeLoadingRow(depth) {
  const indent = 12 + depth * 14;
  return `<div class="explorer-entry explorer-entry--loading" role="treeitem" aria-level="${depth + 1}">
    <button type="button" class="explorer-entry-btn" style="padding-left:${indent}px" disabled>
      <span class="explorer-entry-icon"><span class="spinner"></span></span>
      <span class="explorer-entry-name">Loading…</span>
    </button>
  </div>`;
}

function renderTreeErrorRow(message, depth) {
  const indent = 12 + depth * 14;
  // The button is disabled, so its title tooltip is browser-suppressed — the
  // only explanation of the failure was invisible. The message now renders as
  // visible text beneath the row, indented to the entry name, truncated with
  // the full message on the span's own title (the #491 disclosure family).
  return `<div class="explorer-entry explorer-entry--error" role="treeitem" aria-level="${depth + 1}">
    <button type="button" class="explorer-entry-btn" style="padding-left:${indent}px" disabled>
      <span class="explorer-entry-icon">${svgIcon("file")}</span>
      <span class="explorer-entry-name">Error loading</span>
    </button>
    <span class="explorer-entry-error-msg" style="padding-left:${indent + 19}px" title="${esc(message)}">${esc(message)}</span>
  </div>`;
}

function renderTreeEntry(entry, depth = 0) {
  const isDir = entry.kind === "dir";
  // Files carry their category glyph + tint (the same pair the @-mention
  // picker shows); folders keep the neutral folder glyph.
  const entryIcon = isDir ? svgIcon("folder") : svgIcon(fileIconNameForPath(entry.path));
  const iconClass = isDir ? "" : ` icon-cat--${iconCategoryForPath(entry.path)}`;
  const selected = state.selectedFilePath === entry.path ? " explorer-entry--selected" : "";
  const statusBadge = entry.status ? statusBadgeHtml(entry.status) : "";
  const action = isDir ? "toggle-explorer-dir" : "select-explorer-file";
  const expanded = isDir && state.explorerExpanded?.has?.(entry.path) ? " open" : "";
  // Indent nested entries by depth so the hierarchy is visually clear. Root
  // entries (depth 0) keep the default padding; each level adds 14px.
  const indent = 12 + depth * 14;
  // aria-expanded only applies to directory treeitems. Files would otherwise
  // emit the literal string "undefined", an invalid ARIA value.
  const ariaExpanded = isDir ? ` aria-expanded="${expanded.includes("open")}"` : "";
  const ariaLevel = depth > 0 ? ` aria-level="${depth + 1}"` : "";
  return `<div class="explorer-entry${selected}${expanded}" role="treeitem" data-path="${esc(entry.path)}"${ariaExpanded}${ariaLevel}>
    <button type="button" class="explorer-entry-btn" style="padding-left:${indent}px" data-action="${action}" data-path="${esc(entry.path)}" title="${esc(entry.path)}">
      <span class="explorer-entry-icon${iconClass}">${entryIcon}</span>
      <span class="explorer-entry-name">${esc(entry.name)}</span>
      ${statusBadge}
    </button>
  </div>`;
}

function statusBadgeHtml(status) {
  const labels = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U" };
  // Coerce to string so a truthy non-string status (malformed gateway data)
  // doesn't throw on status[0] — which would crash the entire tree render.
  const s = String(status || "");
  const label = labels[s] || s[0]?.toUpperCase() || "";
  const cls = `explorer-badge explorer-badge--${s}`;
  return `<span class="${cls}" title="${esc(s)}">${esc(label)}</span>`;
}

/* ─── Side-panel content builders ─── */

// The panel chrome (tab strip, launcher, float) lives in render/side-panel.js,
// which calls the content builders below. They are pure HTML-string builders
// over live state, diffed by morphdom; no dispatch logic here.

/// The Explorer tab: the workspace file tree above the file viewer — one tab
/// owns both halves. The tree block scrolls independently and the viewer fills
/// what remains, so a deep tree never pushes the open file off-panel.
export function explorerPanelBody() {
  return `<div class="explorer-panel">
    <div class="explorer-panel-tree">
      <div class="explorer-panel-tree-head">
        <span class="explorer-panel-tree-title">Files</span>
        <button type="button" class="icon" data-action="refresh-project-tree" title="Refresh project tree" aria-label="Refresh project tree">${svgIcon("refresh")}</button>
      </div>
      ${renderExplorerTree()}
    </div>
    <div class="explorer-panel-viewer">${fileViewerBody()}</div>
  </div>`;
}

/// The Explorer tab's viewer half: the selected file's rendered content
/// (opened from the tree above, a transcript link, or the Review scope).
export function fileViewerBody() {
  if (!state.selectedFilePath) {
    return `<div class="inspector-empty"><p>Select a file to view its contents.</p></div>`;
  }
  const filePath = state.selectedFilePath;
  if (state.projectFileLoading) {
    return `<div class="inspector-empty"><p><span class="spinner"></span> Loading ${esc(filePath)}…</p></div>`;
  }
  // A path the gateway cannot resolve is gone (a run created it and a later
  // one removed it) — the panel says so and offers the explorer instead of a
  // Retry that re-asks a question whose answer cannot change. Transient
  // failures keep the Retry.
  if (state.projectFileError) {
    if (isMissingPathError(state.projectFileError)) {
      return `<div class="inspector-empty"><p>${esc(state.projectFileError)}</p>
        <p class="inspector-note">Pick another file in the explorer.</p></div>`;
    }
    return `<div class="inspector-empty inspector-error"><p>${esc(state.projectFileError)}</p>
      <button type="button" data-action="retry-load-file" data-path="${esc(filePath)}">Retry</button></div>`;
  }
  const file = state.projectFileCache[filePath];
  if (!file) {
    return `<div class="inspector-empty"><p>File not loaded.</p></div>`;
  }
  return renderFileContent(file);
}

/// The Review tab: the working-tree diff, or a swarm child's artifact review
/// (card + its diff) when one is open.
export function reviewPanelBody() {
  if (state.artifactReview) {
    return `${renderArtifactReview()}${renderArtifactDiffSection()}`;
  }
  return renderProjectDiff();
}

/// A file is markdown when the gateway says so (`detect_language`) or the
/// extension says it directly — `.markdown` predates the gateway's map, which
/// only knows `md`/`mdx`.
function isMarkdownFile(file) {
  return (file.language || "") === "markdown" || /\.(md|mdx|markdown)$/i.test(file.path || "");
}

/// The rendered view of an HTML doc lives in the Canvas (sandboxed iframe),
/// not this source listing — so `.html`/`.htm` files (the gateway's own
/// `kind_for_extension` set) carry a direct "Show in Canvas" push: operator
/// path, no model turn. Any other file type renders no button.
function renderInCanvasButton(filePath) {
  if (!/\.html?$/i.test(filePath || "")) return "";
  return `<span class="inspector-file-views"><button type="button" class="diff-view-btn" data-action="show-file-in-canvas" data-path="${esc(filePath)}" title="Render this document in the Canvas panel — no model turn">Show in Canvas</button></span>`;
}

/// The Preview/Source segmented toggle on markdown files — same visual family
/// as the diff view's Unified/Split pair, right-aligned in the meta row.
function fileViewToggle() {
  const preview = state.fileViewMode !== "source";
  return `<span class="inspector-file-views" role="group" aria-label="File view">
    <button type="button" class="diff-view-btn${preview ? " active" : ""}" data-action="toggle-file-view" data-mode="preview" aria-pressed="${preview}">Preview</button>
    <button type="button" class="diff-view-btn${!preview ? " active" : ""}" data-action="toggle-file-view" data-mode="source" aria-pressed="${!preview}">Source</button>
  </span>`;
}

/// Whether the image viewer can display a path — the same extension set the
/// gateway's raw route serves (the shared `view_image` map). Narrower than the
/// attachment classifier's list on purpose: `.bmp`/`.tif` attachments exist,
/// but the raw route refuses them, so claiming them here would render a broken
/// frame instead of an honest "not available".
export function isViewableImagePath(filePath) {
  const name = (filePath || "").toLowerCase();
  const dot = name.lastIndexOf(".");
  if (dot === -1) return false;
  return ["png", "jpg", "jpeg", "gif", "webp"].includes(name.slice(dot + 1));
}

/// Whether the player can play a path — the same extension set the gateway's
/// raw route serves for audio (the shared audio map). The check is on the
/// extension rather than on `binary`: a short clip can carry no null byte in
/// the text route's 8 KiB probe and would otherwise render as source.
export function isPlayableAudioPath(filePath) {
  const name = (filePath || "").toLowerCase();
  const dot = name.lastIndexOf(".");
  if (dot === -1) return false;
  return ["mp3", "wav", "wave", "m4a", "aac", "flac", "ogg", "opus", "weba"].includes(
    name.slice(dot + 1),
  );
}

/// The image viewer's body for a binary image file: the meta row (path · size
/// · mime) over the decoded frame. `state.projectMediaCache` holds either the
/// loaded image or the raw route's refusal — a failing frame is reported with
/// the gateway's own message and a retry, never a broken <img>.
function renderImageViewer(filePath, size) {
  const entry = state.projectMediaCache[filePath];
  const meta = `<div class="inspector-file-meta">
      <span class="inspector-meta-item">${esc(filePath)}</span>
      ${size != null ? `<span class="inspector-meta-item">${formatBytes(size)}</span>` : ""}
      ${entry?.mime ? `<span class="inspector-meta-item">${esc(entry.mime)}</span>` : ""}
    </div>`;
  if (entry?.dataUrl) {
    return `<div class="inspector-file">${meta}
      <div class="inspector-file-content inspector-image-frame">
        <img class="inspector-image" src="${entry.dataUrl}" alt="${esc(filePath)}" />
      </div>
    </div>`;
  }
  if (entry?.error) {
    return `<div class="inspector-file">${meta}
      <div class="inspector-empty inspector-error"><p>${esc(entry.error)}</p>
        <button type="button" data-action="retry-load-file" data-path="${esc(filePath)}">Retry</button></div>
    </div>`;
  }
  return `<div class="inspector-file">${meta}
    <div class="inspector-empty"><p><span class="spinner"></span> Loading image…</p></div>
  </div>`;
}

/// The audio player's body for a playable file: the meta row (path · size ·
/// mime) over a native `<audio controls>`. WebKit draws the transport itself,
/// so this is the element and nothing else.
///
/// The cache entry carries an object URL rather than a data URL. The panel
/// patches on every state change and morphdom compares each attribute against
/// the live node, so a multi-megabyte base64 `src` would be re-compared on
/// every repaint — and because the attribute value never changes, morphdom
/// leaves the node alone and playback survives the patch.
function renderAudioViewer(filePath, size) {
  const entry = state.projectMediaCache[filePath];
  const meta = `<div class="inspector-file-meta">
      <span class="inspector-meta-item">${esc(filePath)}</span>
      ${size != null ? `<span class="inspector-meta-item">${formatBytes(size)}</span>` : ""}
      ${entry?.mime ? `<span class="inspector-meta-item">${esc(entry.mime)}</span>` : ""}
    </div>`;
  if (entry?.objectUrl) {
    return `<div class="inspector-file">${meta}
      <div class="inspector-file-content inspector-audio-frame">
        <audio class="inspector-audio" controls preload="metadata" src="${esc(entry.objectUrl)}"></audio>
      </div>
    </div>`;
  }
  if (entry?.error) {
    return `<div class="inspector-file">${meta}
      <div class="inspector-empty inspector-error"><p>${esc(entry.error)}</p>
        <button type="button" data-action="retry-load-file" data-path="${esc(filePath)}">Retry</button></div>
    </div>`;
  }
  return `<div class="inspector-file">${meta}
    <div class="inspector-empty"><p><span class="spinner"></span> Loading audio…</p></div>
  </div>`;
}

function renderFileContent(file) {
  const lang = file.language || "";
  const langClass = lang ? ` language-${esc(lang)}` : "";
  const sizeInfo = file.size != null ? `<span class="inspector-meta-item">${formatBytes(file.size)}</span>` : "";
  const truncation = file.truncated ? `<div class="inspector-truncation">File truncated — showing first 512 KB.</div>` : "";
  // Audio is claimed before the binary branch: a short clip can miss the text
  // route's null-byte probe, and a player beats a source listing either way.
  if (isPlayableAudioPath(file.path)) {
    return renderAudioViewer(file.path, file.size);
  }
  if (file.binary) {
    if (isViewableImagePath(file.path)) {
      return renderImageViewer(file.path, file.size);
    }
    return `<div class="inspector-file"><div class="inspector-binary">Binary file — preview not available.</div></div>`;
  }
  const markdown = isMarkdownFile(file);
  // The meta row opens with the file's category glyph + tint, the same pair
  // the explorer tree shows for this path.
  const meta = `<div class="inspector-file-meta">
      <span class="inspector-meta-item inspector-meta-path"><span class="icon-cat--${iconCategoryForPath(file.path)}">${svgIcon(fileIconNameForPath(file.path))}</span> ${esc(file.path)}</span>
      ${sizeInfo}
      ${lang ? `<span class="inspector-meta-item">${esc(lang)}</span>` : ""}
      ${markdown ? fileViewToggle() : renderInCanvasButton(file.path)}
    </div>`;
  if (markdown && state.fileViewMode !== "source") {
    return `<div class="inspector-file">
      ${meta}
      ${truncation}
      <div class="inspector-file-content inspector-file-markdown markdown-body">${renderMarkdown(file.content || "")}</div>
    </div>`;
  }
  const content = file.content || "";
  // Highlight the whole file once, then split into per-line HTML preserving
  // multi-line span nesting (so a block comment or triple-quoted string stays
  // colored on every line it spans). Empty/whitespace-only lines render as a
  // single space so the table row keeps its height.
  const highlight = content
    ? highlightedLinesWithReport(content, lang)
    : { lines: [], tier: "whole", spans: 0 };
  const lineHtml = highlight.lines;
  logHighlightProbe(file.path, lang, highlight);
  const rows = (lineHtml.length ? lineHtml : [""]).map((html, i) => {
    const lineNum = i + 1;
    const cell = html || " ";
    return `<tr><td class="line-num">${lineNum}</td><td class="line-code"><pre><code class="hljs${langClass}">${cell}</code></pre></td></tr>`;
  }).join("");
  return `<div class="inspector-file">
    ${meta}
    ${truncation}
    <div class="inspector-file-content">
      <table class="file-lines" aria-label="File contents"${highlightProbeAttrs(lang, highlight)}>
        <tbody>${rows}</tbody>
      </table>
    </div>
  </div>`;
}

/// The highlighting diagnostic probe: which tier produced this file's lines,
/// the language it was highlighted as, and how many token spans survived into
/// the rendered rows.
///
/// The Files panel rendered some files plain while the Review tab colored the
/// same file and no test engine reproduced the failure, so the answer has to
/// come from the real app: the whole-file pass runs inside WKWebView and the
/// HTML→table render runs through morphdom, and neither is observable from a
/// test. The three values separate the outcomes — a healthy span count next to
/// plain text means the render lost the spans (DOM/patch or CSS); zero spans at
/// tier `escaped` means the engine threw on this file; zero spans at tier
/// `whole` means the language resolved to a grammar with no tokens at all, so
/// the file was never highlighted to begin with.
///
/// The attributes ride the TABLE, not each row: the tier is a property of the
/// whole file, and this is the surface the WebView memory work measures — three
/// attributes per line would multiply the payload by the line count and answer
/// nothing extra.
function highlightProbeAttrs(lang, highlight) {
  return ` data-hl-tier="${esc(highlight.tier)}" data-hl-lang="${esc(lang || "")}" data-hl-spans="${highlight.spans}"`;
}

/// One `console.debug` per file load carrying the same three values — the
/// operator reads the console in the Web Inspector, which beats hunting for the
/// probe element. Deduped by path+tier+span count so a re-render per state
/// change cannot flood the console; the set clears rather than growing without
/// bound.
const probedFiles = new Set();
function logHighlightProbe(path, lang, highlight) {
  if (!highlight.lines.length) return;
  const key = `${path}\u0000${highlight.tier}\u0000${highlight.spans}`;
  if (probedFiles.has(key)) return;
  if (probedFiles.size >= 128) probedFiles.clear();
  probedFiles.add(key);
  console.debug(
    `[oxagent] file-view highlight: tier=${highlight.tier} lang=${lang || "(none)"} spans=${highlight.spans} lines=${highlight.lines.length} path=${path}`,
  );
}

/// The per-call view: the Review tab answering a patch chip's click from the
/// call's own persisted `file_diffs`. The working tree moves on — commits,
/// staging, later runs — but the call's diff is fixed, so this view never
/// reads the tree and never needs a fetch.
function renderCallDiff(callDiff) {
  const scope = `<span class="diff-scope" title="${esc(`${callDiff.path} — as this call changed it`)}">${svgIcon("diff")}<span class="diff-scope-path">${esc(callDiff.path)}</span><span class="diff-scope-call">this call</span></span>`;
  const toolbar = `<div class="diff-toolbar">
    ${scope}
    <span class="diff-toolbar-actions">
      <button type="button" class="diff-view-btn diff-toolbar-btn" data-action="review-diff-scope" data-path="" title="Show every changed file">All changes</button>
      <button type="button" class="diff-view-btn diff-toolbar-btn" data-action="review-working-tree" title="Show the working tree as it stands now">${svgIcon("refresh")} Working tree</button>
      ${diffViewToggle()}
    </span>
  </div>`;
  const body = toolDiffBlock(callDiff.entries)
    || `<div class="inspector-empty"><p>This call recorded no file diff.</p></div>`;
  return `${toolbar}<div class="inspector-note">The change this call made — kept as recorded, even after commits or later edits move the working tree.</div>${body}`;
}

/// The one-letter change mark the index rows carry — the same vocabulary the
/// explorer tree's status badges use, so a file reads the same in both places.
const KIND_LETTERS = { modified: "M", added: "A", deleted: "D", renamed: "R", binary: "B" };

/// The Review tab's session index: every file the transcript recorded an edit
/// to, newest first, each row the scope control for that file's diff.
///
/// It reads the transcript rather than the tree (state/changed-files.js), which
/// is what keeps the tab legible when the working tree is clean — the list
/// still names what the run did. So it renders in EVERY working-tree state,
/// beside the toolbar rather than under the diff, and an empty transcript is
/// the only case that ships nothing.
function renderRecentFiles(rows) {
  if (!rows.length) return "";
  const scope = reviewDiffScope();
  const items = rows.map((row) => {
    const active = scope === row.path;
    const edits = row.edits > 1
      ? `<span class="recent-file-edits" title="Edited ${row.edits} times">${row.edits}×</span>`
      : "";
    return `<button type="button" class="recent-file${active ? " recent-file--active" : ""}" data-action="review-diff-scope" data-path="${esc(row.path)}" aria-pressed="${active}" title="${esc(row.path)}">
      <span class="recent-file-kind recent-file-kind--${esc(row.kind)}">${esc(KIND_LETTERS[row.kind] || "M")}</span>
      <span class="recent-file-path">${esc(row.path)}</span>
      ${edits}
      <span class="recent-file-stats"><span class="diff-stat diff-stat--add">+${row.added}</span><span class="diff-stat diff-stat--del">-${row.removed}</span></span>
    </button>`;
  }).join("");
  return `<div class="recent-files" role="group" aria-label="Files this session changed">
    <div class="recent-files-head"><span class="recent-files-title">Changed this session</span><span class="recent-files-count">${rows.length}</span></div>
    <div class="recent-files-list">${items}</div>
  </div>`;
}

/// The working-tree diff for the Review tab: the scope toolbar, the session's
/// changed-file index, then whatever the cache holds for the file in focus (or
/// the whole working tree).
///
/// The toolbar and the index render in every state — an empty or failed panel
/// still has to say WHAT it is scoped to, offer the way back to the whole tree,
/// and name the edits the session did make.
function renderProjectDiff() {
  // The per-call view owns the tab while it is set — it answers the chip's
  // click from the transcript, before any tree state gets a word in.
  if (state.reviewCallDiff) return renderCallDiff(state.reviewCallDiff);
  const scope = reviewDiffScope();
  const toolbar = diffToolbar(scope);
  const recent = renderRecentFiles(recentlyChangedFiles());
  const cached = state.projectDiffCache[projectDiffCacheKey(scope)];
  // Why the panel is showing a different scope than the one that was clicked.
  // A dead scope (the file is gone) recovers to the whole tree in the loader;
  // without this line the scope change would be silent.
  const notice = state.projectDiffNotice
    ? `<div class="inspector-note">${esc(state.projectDiffNotice)}</div>`
    : "";
  // A load over cached content revalidates in the background; only a first
  // load may replace the view with a spinner or an error.
  if (state.projectDiffLoading && !cached) {
    return `${toolbar}${notice}${recent}<div class="inspector-empty"><p><span class="spinner"></span> Loading diff…</p></div>`;
  }
  if (state.projectDiffError && !cached) {
    // The gone-path class never reaches here with Retry: the loader drops the
    // dead scope and re-reads the whole tree instead. Anything that does land
    // here is transient, and re-asking is exactly right.
    return `${toolbar}${notice}${recent}<div class="inspector-empty inspector-error"><p>${esc(state.projectDiffError)}</p>
      <button type="button" data-action="retry-load-diff">Retry</button></div>`;
  }
  if (!cached) {
    // Reached when the panel is showing a scope nothing has fetched yet (a
    // restored float, a session whose focus changed under it). A button, not a
    // dead end: opening the tab fetches, so this is the recovery path.
    return `${toolbar}${notice}${recent}<div class="inspector-empty"><p>No diff loaded for this scope.</p>
      <button type="button" data-action="refresh-project-diff">Load diff</button></div>`;
  }
  if (!cached.files?.length) {
    // The tree's verdict. Under a non-empty index it has to say WHY the tree is
    // empty beneath those rows: committed or ignored is the whole story, and
    // without it the list and the line read as a contradiction.
    const empty = scope
      ? `No changes to ${esc(scope)}.`
      : recent
        ? "No changes in the working tree — the edits above are already committed or ignored."
        : "No changes in the working tree.";
    // The tree cannot answer for every path a session wrote: a run working in a
    // nested checkout (`.oxagent/worktrees/<name>/…`), a root git ignores, or a
    // commit that landed before the click all leave this scope empty — directly
    // under an index row that counted the file's lines. The transcript kept
    // that change, and the row's stat was counted from that same copy, so the
    // click answers with it instead of denying the edit printed beside it.
    const recorded = scope ? recordedDiffForPath(scope) : null;
    const recordedBlock = recorded ? toolDiffBlock([recorded]) : "";
    if (recordedBlock) {
      return `${toolbar}${notice}${recent}<div class="inspector-note">The working tree shows no change to ${esc(scope)} — committed, ignored, or inside another checkout. Below is the change this session recorded.</div>${recordedBlock}`;
    }
    return `${toolbar}${notice}${recent}<div class="inspector-empty"><p>${empty}</p></div>`;
  }
  return `${toolbar}${notice}${recent}${renderDiffFiles(cached)}`;
}

/// The Review tab's diff controls: the scope this panel is reading, the way
/// back to the whole working tree, the commit-message draft, a re-read, and
/// the unified/split toggle.
function diffToolbar(scope) {
  const refresh = `<button type="button" class="diff-view-btn diff-toolbar-btn" data-action="refresh-project-diff" title="Re-read the diff from the working tree">${svgIcon("refresh")} Refresh</button>`;
  const allChanges = scope
    ? `<button type="button" class="diff-view-btn diff-toolbar-btn" data-action="review-diff-scope" data-path="" title="Show every changed file">All changes</button>`
    : "";
  const draftBusy = Boolean(state.commitDraftBusy);
  const draft = `<button type="button" class="diff-view-btn diff-toolbar-btn" data-action="draft-commit-message" title="Draft a commit message from this diff and copy it" ${draftBusy ? "disabled" : ""}>${svgIcon("git-commit")} ${draftBusy ? "Drafting…" : "Draft message"}</button>`;
  return `<div class="diff-toolbar">
    <span class="diff-scope" title="${esc(scope || "The whole working tree")}">${svgIcon("diff")}<span class="diff-scope-path">${esc(scope || "Working tree")}</span></span>
    <span class="diff-toolbar-actions">${allChanges}${draft}${refresh}${diffViewToggle()}</span>
  </div>`;
}

/// The unified/split pair — the whole control set for an artifact diff, and
/// one group of several in the Review tab's toolbar.
function diffViewToggle() {
  const splitMode = state.diffViewMode === "split";
  return `<span class="diff-view-toggle">
    <button type="button" class="diff-view-btn ${!splitMode ? "active" : ""}" data-action="toggle-diff-view" data-mode="unified" title="Unified diff" aria-pressed="${!splitMode}">Unified</button>
    <button type="button" class="diff-view-btn ${splitMode ? "active" : ""}" data-action="toggle-diff-view" data-mode="split" title="Side-by-side diff" aria-pressed="${splitMode}">Split</button>
  </span>`;
}

/// The diff body (one block per file), with no chrome of its own — callers
/// frame it with their own controls.
function renderDiffFiles(diff) {
  const splitMode = state.diffViewMode === "split";
  return `<div class="diff-viewer ${splitMode ? "diff-viewer--split" : ""}">${diff.files.map(renderDiffFile).join("")}</div>`;
}

/// The per-call diff block a transcript's tool cell renders: the engine writes
/// one entry per changed file onto the tool result's `data.file_diffs`, and the
/// same parser + renderer the panel uses turns it into the same diff. Entries
/// are `{ path, diff, truncated }`.
export function toolDiffBlock(entries) {
  const files = [];
  let truncated = false;
  for (const entry of entries) {
    const text = String(entry?.diff || "");
    if (!text) continue;
    if (entry?.truncated) truncated = true;
    files.push(...parseDiff(text).files);
  }
  if (!files.length) return "";
  const note = truncated
    ? `<div class="tc-diff-note">Diff cut short — click the file to see the whole change.</div>`
    : "";
  return `<div class="tc-diff">${renderDiffFiles({ files })}${note}</div>`;
}

// Kept as the artifact review's entry point: an artifact diff has no working-
// tree scope to control, so it carries the view toggle alone.
function renderDiff(diff) {
  if (!diff.files?.length) {
    return `<div class="inspector-empty"><p>No changes in working tree.</p></div>`;
  }
  return `${diffViewToggle()}${renderDiffFiles(diff)}`;
}

function renderDiffFile(file) {
  // The gateway's DiffFile carries old_path/new_path/kind/hunks — no per-file
  // stat fields. Prefer new_path (the post-change name), fall back to old_path
  // (pure deletions), then the legacy aliases for older clients. Stats are
  // computed by folding the hunk lines so the header always reflects reality.
  const path = file.new_path || file.old_path || file.file_path || file.path || "";
  const { additions, deletions } = diffStats(file);
  const header = `<div class="diff-file-header">
    <span class="diff-file-path">${esc(path)}</span>
    <span class="diff-file-stats">
      <span class="diff-stat diff-stat--add">+${additions}</span>
      <span class="diff-stat diff-stat--del">-${deletions}</span>
    </span>
  </div>`;
  // Derive a language for optional inline highlighting from the file path so
  // added/removed lines show colored tokens (like GitHub). Falls back to null
  // (no highlighting) for unknown extensions.
  const lang = diffLanguage(path);
  const renderHunk = (hunk) => renderDiffHunk(hunk, lang);
  const hunks = (file.hunks || []).map(renderHunk).join("");
  return `<div class="diff-file">${header}<div class="diff-hunks">${hunks}</div></div>`;
}

/// Sum additions/deletions across a file's hunks. Falls back to the legacy
/// `file.additions`/`file.deletions` fields when present (older clients) and
/// there are no hunk lines to count.
function diffStats(file) {
  const { added, removed } = countDiffLines(file);
  if (!added && !removed) {
    return { additions: file.additions || 0, deletions: file.deletions || 0 };
  }
  return { additions: added, deletions: removed };
}

/// Resolve a language for diff-line highlighting from a file path. Mirrors the
/// gateway's extension→language map for the common cases; returns null when no
/// mapping applies (the renderer then renders lines unhighlighted).
function diffLanguage(filePath) {
  const ext = String(filePath || "").split(".").pop()?.toLowerCase() || "";
  return DIFF_LANG_BY_EXT[ext] || null;
}

// A focused subset of the gateway's detect_language — enough to color the
// languages that appear in this repo (rust, js/ts, css, json, toml, md, sh).
// Unknown extensions fall through to null (unhighlighted), which is fine — the
// add/delete background tint still carries the diff signal.
const DIFF_LANG_BY_EXT = {
  rs: "rust", rlib: "rust",
  js: "javascript", mjs: "javascript", cjs: "javascript", jsx: "javascriptreact",
  ts: "typescript", tsx: "typescriptreact",
  json: "json", toml: "toml", yaml: "yaml", yml: "yaml",
  md: "markdown", mdx: "markdown",
  html: "html", htm: "html",
  css: "css", scss: "scss", sass: "sass", less: "less",
  sh: "bash", bash: "bash", zsh: "bash",
  py: "python", go: "go", java: "java", rb: "ruby",
  c: "c", h: "c", cpp: "cpp", hpp: "cpp", cc: "cpp", hh: "cpp",
  swift: "swift", kt: "kotlin", sql: "sql",
};

function renderDiffHunk(hunk, lang) {
  const header = hunk.header ? `<div class="diff-hunk-header">${esc(hunk.header)}</div>` : "";
  const splitMode = state.diffViewMode === "split";
  const lines = splitMode
    ? renderSplitLines(hunk.lines || [], lang)
    : (hunk.lines || []).map((line) => renderDiffLine(line, lang)).join("");
  return `<div class="diff-hunk">${header}<table class="diff-lines" aria-label="Diff"><tbody>${lines}</tbody></table></div>`;
}

// Side-by-side diff: pair delete+add lines into rows with old/new columns.
// Context lines appear in both columns; deletes in the left; adds in the right.
function renderSplitLines(lines, lang) {
  const rows = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const kind = line.kind || "context";
    if (kind === "context") {
      rows.push(renderSplitRow(line, line, lang));
      i += 1;
    } else if (kind === "delete") {
      // Collect consecutive deletes.
      const deletes = [];
      while (i < lines.length && (lines[i].kind || "context") === "delete") {
        deletes.push(lines[i]);
        i += 1;
      }
      // Pair with following adds.
      const adds = [];
      while (i < lines.length && (lines[i].kind || "context") === "add") {
        adds.push(lines[i]);
        i += 1;
      }
      const max = Math.max(deletes.length, adds.length);
      for (let j = 0; j < max; j += 1) {
        rows.push(renderSplitRow(deletes[j] || null, adds[j] || null, lang));
      }
    } else {
      // Add without preceding delete.
      rows.push(renderSplitRow(null, line, lang));
      i += 1;
    }
  }
  return rows.join("");
}

function renderSplitRow(oldLine, newLine, lang) {
  // Line numbers come from the gateway as old_line_no/new_line_no (the unified
  // renderer reads the same names).
  const oldNum = oldLine?.old_line_no != null ? String(oldLine.old_line_no) : "";
  const newNum = newLine?.new_line_no != null ? String(newLine.new_line_no) : "";
  const oldHtml = highlightDiffLine(oldLine?.content || "", lang);
  const newHtml = highlightDiffLine(newLine?.content || "", lang);
  const oldKind = oldLine ? ` diff-cell--${oldLine.kind || "context"}` : " diff-cell--empty";
  const newKind = newLine ? ` diff-cell--${newLine.kind || "context"}` : " diff-cell--empty";
  return `<tr class="diff-line-split">
    <td class="diff-line-num">${oldNum}</td>
    <td class="diff-line-cell${oldKind}"><pre><code class="hljs">${oldHtml || " "}</code></pre></td>
    <td class="diff-line-num">${newNum}</td>
    <td class="diff-line-cell${newKind}"><pre><code class="hljs">${newHtml || " "}</code></pre></td>
  </tr>`;
}

function renderDiffLine(line, lang) {
  const kind = line.kind || "context";
  const cls = `diff-line diff-line--${kind}`;
  // Correct field names: old_line_no/new_line_no (matching the gateway + the
  // split renderer).
  const oldNum = line.old_line_no != null ? String(line.old_line_no) : "";
  const newNum = line.new_line_no != null ? String(line.new_line_no) : "";
  const html = highlightDiffLine(line.content || "", lang);
  return `<tr class="${cls}">
    <td class="diff-line-old">${oldNum}</td>
    <td class="diff-line-new">${newNum}</td>
    <td class="diff-line-content"><pre><code class="hljs">${html}</code></pre></td>
  </tr>`;
}

/// Highlight a single diff line's content for inline syntax coloring. Each diff
/// line is independent text, so a per-line `highlightCode` call is safe (no
/// multi-line construct can span lines within a single diff line). Returns
/// escaped HTML when no language is known — keeps the add/delete background tint
/// as the primary signal, with token coloring layered on top.
function highlightDiffLine(content, lang) {
  if (!lang || !content) return esc(content || "");
  return highlightCode(content, lang);
}

/* ─── Artifact Review ─── */

function renderArtifactReview() {
  const art = state.artifactReview;
  if (!art) return `<div class="inspector-empty"><p>No artifact selected.</p></div>`;
  if (art.loading) {
    return `<div class="inspector-empty"><p><span class="spinner"></span> Loading artifact…</p></div>`;
  }
  if (art.error) {
    return `<div class="inspector-empty inspector-error"><p>${esc(art.error)}</p></div>`;
  }
  const a = art.artifact || {};
  const stateLabel = a.integration_state || "pending_review";
  const changedFiles = a.changed_files || [];
  const stats = a.stats || {};
  const baseRev = a.base_revision ? a.base_revision.slice(0, 8) : "";
  const headRev = a.head_revision ? a.head_revision.slice(0, 8) : "";
  const applying = art.applying ? "inline-spinner" : "";
  return `<div class="artifact-review">
    <div class="artifact-review-header">
      <span class="artifact-badge artifact-badge--${esc(stateLabel)}">${esc(stateLabel.replace(/_/g, " "))}</span>
      ${baseRev ? `<span class="artifact-meta">Base: ${esc(baseRev)}</span>` : ""}
      ${headRev ? `<span class="artifact-meta">Head: ${esc(headRev)}</span>` : ""}
      <button type="button" class="diff-view-btn artifact-review-exit" data-action="close-artifact-review" title="Show the working-tree diff">Working tree</button>
    </div>
    ${changedFiles.length ? `<div class="artifact-changed-files">
      <strong>${changedFiles.length} changed file${changedFiles.length === 1 ? "" : "s"}</strong>
      <ul>${changedFiles.map((f) => `<li>${esc(f)}</li>`).join("")}</ul>
    </div>` : ""}
    ${stats.insertions != null ? `<div class="artifact-stats">
      <span class="diff-stat diff-stat--add">+${stats.insertions}</span>
      <span class="diff-stat diff-stat--del">-${stats.deletions || 0}</span>
    </div>` : ""}
    ${art.result ? `<div class="artifact-result${stateLabel === "conflict" ? " artifact-result--conflict" : ""}">${esc(art.result)}</div>` : ""}
    ${stateLabel === "conflict" ? `<div class="artifact-hint">The project branch moved since the child ran, or a path collided. You can retry — the cherry-pick was aborted and the working tree is clean.</div>` : ""}
    <div class="artifact-actions">
      ${(stateLabel === "pending_review" || stateLabel === "conflict") ? `
        <button type="button" class="primary" data-action="apply-artifact" data-child="${esc(String(art.childIndex))}" ${applying ? "disabled" : ""}>${applying ? "Applying…" : (stateLabel === "conflict" ? "Retry apply" : "Apply changes")}</button>
        <button type="button" class="danger" data-action="discard-artifact" data-child="${esc(String(art.childIndex))}">Discard</button>
      ` : ""}
    </div>
  </div>`;
}

function renderArtifactDiffSection() {
  const art = state.artifactReview;
  if (!art) return "";
  if (art.diffLoading) {
    return `<div class="inspector-empty"><p><span class="spinner"></span> Loading diff…</p></div>`;
  }
  if (art.diffError) {
    return `<div class="inspector-empty inspector-error"><p>${esc(art.diffError)}</p></div>`;
  }
  const diff = art.diff;
  if (!diff) {
    return `<div class="inspector-empty"><p>No diff available.</p></div>`;
  }
  // The swarm child-diff endpoint returns the raw unified diff as a string
  // under `.diff` (captured on the flight receipt), not the structured
  // `files[]` the project Changes endpoint returns. Parse it into the same
  // shape so the shared renderer handles both. If the response already carries
  // structured files (future-proof), pass it through unchanged.
  const structured = diff.files ? diff : parseDiff(diff.diff || "");
  return renderDiff(structured);
}

/* ─── Helpers ─── */
