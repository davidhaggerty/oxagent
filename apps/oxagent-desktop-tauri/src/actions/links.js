// Link clicks in rendered content (transcript markdown, About, docs).
//
// The webview IS the app shell, so an anchor must never navigate it. A plain
// click goes straight to the destination the link names: a loopback http(s)
// target opens in the in-app Canvas when the Canvas is enabled (the panel
// opens/focuses on the tab, and the gateway push reuses an open tab at that
// URL), everything else opens in the operator's browser (the shell's
// `open_in_browser`, scheme-gated http/https).
//
// Modified clicks (⌘/Ctrl/Shift/Alt) and middle clicks always go to the
// browser — the platform habit for "I already know where I want this".
// Right-click opens the link menu — Open in Browser, Open in Canvas (loopback,
// Canvas enabled) and Copy Link — because a link you cannot open is still a
// link you want on the clipboard.

import { state, openUrlInCanvas, selectedSession } from "../state.js";
import { invoke } from "@tauri-apps/api/core";
import { loadProjectFile, loadProjectFileIndex, loadProjectTree, sessionProjectRoot } from "../api.js";
import { panelSessionId } from "../state/panel-session.js";
import { renderContextMenu, showToast } from "../render/_internal.js";

/// Only absolute http(s) is a web link. `mailto:`, a `#fragment`, or a relative
/// path keeps its native behavior — the markdown sanitizer already neutralizes
/// dangerous schemes to `href="#"`, which lands here and is left alone.
export function isWebLink(href) {
  return /^https?:\/\//i.test(String(href || "").trim());
}

/// A schemeless href names something in the workspace: a model's
/// `[README](README.md)` is the ordinary shape of a reply. Protocol-relative
/// (`//host/x`) is a web URL missing its scheme, and a bare `#fragment` stays
/// the document's own business, so neither is ours.
export function isWorkspaceLink(href) {
  const raw = String(href || "").trim();
  if (!raw || raw.startsWith("#") || raw.startsWith("//")) return false;
  return !/^[a-z][a-z0-9+.-]*:/i.test(raw);
}

/// The workspace-relative path an href names, or `null` when it names none: a
/// fragment-only href, nothing left after decoding, or a `..` escape. An
/// absolute path that really is inside the session workspace resolves too, so a
/// link a model wrote from an absolute path still opens.
export function workspaceLinkPath(root, href) {
  if (!isWorkspaceLink(href)) return null;
  const workspace = String(root || "").trim().replace(/\/+$/, "");
  let raw = String(href).trim().split("#")[0].split("?")[0];
  try {
    raw = decodeURIComponent(raw);
  } catch {
    // A malformed escape is not an escape — keep the literal text.
  }
  raw = raw.trim();
  if (!raw) return null;
  if (raw.startsWith("/")) {
    if (workspace && (raw === workspace || raw.startsWith(`${workspace}/`))) {
      return raw.slice(workspace.length).replace(/^\/+/, "") || null;
    }
    // Root-relative docs links (`/docs/guide.md`) are written from the repo
    // root — the only root the transcript has.
    if (!workspace) return null;
    raw = raw.replace(/^\/+/, "");
  }
  if (/(?:^|\/)\.\.(?:\/|$)/.test(raw)) return null;
  return raw.replace(/^\.\/+/, "") || null;
}

/// Resolve a transcript path to an absolute one inside the session workspace.
/// `null` means "not ours to open": a `..` segment, or an absolute path outside
/// the workspace. The shell's reveal command refuses a missing file too, so a
/// stale path toasts instead of opening the file manager at nothing.
export function absoluteWorkspacePath(root, rawPath) {
  const raw = String(rawPath || "").trim();
  const workspace = String(root || "").trim().replace(/\/+$/, "");
  if (!raw) return null;
  if (raw.startsWith("/")) {
    if (!workspace) return null;
    return raw === workspace || raw.startsWith(`${workspace}/`) ? raw : null;
  }
  if (/(?:^|\/)\.\.(?:\/|$)/.test(raw)) return null;
  if (!workspace) return null;
  return `${workspace}/${raw.replace(/^\.\//, "")}`;
}

/// The workspace file index (GET /project/files, workspace-relative, capped)
/// for the selected session: the cache the `@`-mention picker already fills,
/// else one fetch. `[]` when the gateway cannot answer — a reveal that needs
/// it then simply fails as it did before.
async function workspaceFileIndex() {
  const cached = state.projectFileIndex;
  if (cached && cached.sessionId === panelSessionId()) {
    return Array.isArray(cached.entries) ? cached.entries : [];
  }
  const loaded = await loadProjectFileIndex().catch(() => null);
  return Array.isArray(loaded?.entries) ? loaded.entries : [];
}

/// The workspace the panel's paths belong to: the selected thread's declared
/// root, or — while a benchmark cell's transcript is on screen — that cell's
/// own root, which no thread-level root can spell. A cell's paths are relative
/// to its fixture copy, so resolving them against the thread would refuse
/// every one of them.
async function panelRoot() {
  const threadRoot = selectedSession()?.project_root;
  const scope = panelSessionId();
  if (!scope || scope === state.selectedSessionId) return threadRoot;
  return (await sessionProjectRoot(scope)) || threadRoot;
}

/// Match a path named in prose against the file index when the literal join
/// from the workspace root is not a file. Models name files the way the file
/// reads in its own tree — `agent/src/prefix_fingerprint.rs` for a crate that
/// lives under `crates/` — so the literal join lands on nothing and the
/// shell's reveal refuses it ("Path does not exist"). The answer is the
/// indexed file whose path ends with the named one; several candidates
/// resolve shallowest-first (the index itself is capped shallowest-first, so
/// the literal file outranks a deeper namesake), then by length and path, so
/// the pick is stable. Absolute input is never re-rooted; `null` means the
/// index knows no such file.
export function indexedPathMatch(entries, rawPath) {
  const raw = String(rawPath || "").trim().replace(/^\.\//, "").replace(/\/+$/, "");
  if (!raw || raw.startsWith("/")) return null;
  const wanted = raw.toLowerCase();
  let best = null;
  for (const entry of Array.isArray(entries) ? entries : []) {
    const path = String(entry?.path || "");
    if (!path) continue;
    const lower = path.toLowerCase();
    if (lower !== wanted && !lower.endsWith(`/${wanted}`)) continue;
    if (!best || shallowerPath(path, best)) best = path;
  }
  return best;
}

function shallowerPath(candidate, current) {
  const depth = (path) => path.split("/").length;
  if (depth(candidate) !== depth(current)) return depth(candidate) < depth(current);
  if (candidate.length !== current.length) return candidate.length < current.length;
  return candidate < current;
}

/// Reveal `rawPath` in the platform file manager, tolerating a path named
/// from somewhere other than the workspace root: the literal join is tried
/// first (it is a single syscall, and a correct path stays a correct path
/// even when the capped index does not list it), and only a refused reveal
/// consults the index for the file the name actually belongs to. Returns
/// `{ path }` on success, `{ error }` when neither attempt revealed
/// anything, and `{ outside: true }` when the path is not this workspace's.
async function revealTranscriptPath(root, rawPath) {
  const literal = absoluteWorkspacePath(root, rawPath);
  if (!literal) return { outside: true };
  try {
    await invoke("reveal_in_finder", { path: literal });
    return { path: literal };
  } catch (error) {
    const indexed = indexedPathMatch(await workspaceFileIndex(), rawPath);
    const resolved = indexed ? absoluteWorkspacePath(root, indexed) : null;
    if (!resolved || resolved === literal) return { error };
    try {
      await invoke("reveal_in_finder", { path: resolved });
      return { path: resolved };
    } catch (resolvedError) {
      return { error: resolvedError };
    }
  }
}

/// The absolute path a ⌘/Ctrl-click copies: the indexed file the name
/// resolves to when this session's index is already cached, else the literal
/// join. No fetch here — a copy must not wait on the gateway, and the literal
/// path is the right answer whenever the name really is workspace-relative.
function copyablePath(root, rawPath) {
  const cached = state.projectFileIndex;
  const entries = cached?.sessionId === state.selectedSessionId ? cached.entries : null;
  return absoluteWorkspacePath(root, indexedPathMatch(entries, rawPath) || rawPath);
}

/// Whether the Canvas may frame this URL: loopback only, the same rule the
/// gateway enforces on `show_url` (`shared::canvas`). Public sites are the
/// system browser's job.
export function isLoopbackLink(href) {
  try {
    const { hostname } = new URL(href);
    return (
      hostname === "localhost" ||
      hostname === "127.0.0.1" ||
      hostname === "[::1]" ||
      hostname === "::1"
    );
  } catch {
    return false;
  }
}

/// The menu for one link. Order is the decision order: the browser is always
/// available, the Canvas only for a loopback target while the Canvas is on,
/// then the clipboard.
export function linkMenuItems(href) {
  const url = String(href || "").trim();
  if (!isWebLink(url)) return [];
  const items = [{ action: "link-open-browser", label: "Open in Browser", dataset: { url } }];
  if (isLoopbackLink(url) && state.canvasEnabled) {
    items.push({ action: "link-open-canvas", label: "Open in Canvas", dataset: { url } });
  }
  items.push("hr", { action: "link-copy", label: "Copy Link", dataset: { url } });
  return items;
}

async function openInBrowser(url) {
  if (!isWebLink(url)) return;
  try {
    await invoke("open_in_browser", { url });
  } catch (error) {
    showToast(`Couldn't open browser: ${String(error?.message ?? error)}`, "error");
  }
}

/// Anchor the menu under the link's own rect. Keyboard activation reports
/// pointerless coordinates, so the rect is the anchor in both cases — the
/// context-menu renderer clamps it inside the viewport.
function menuPoint(anchor) {
  const rect = anchor.getBoundingClientRect();
  return { x: rect.left, y: rect.bottom + 4 };
}

function openLinkMenu(anchor, href, point = null) {
  const items = linkMenuItems(href);
  if (!items.length) return;
  const { x, y } = point || menuPoint(anchor);
  state.contextMenu = { kind: "link", x, y, items, trigger: anchor };
  renderContextMenu();
}

/// Open a relative link's file in the Explorer viewer — the app's one surface
/// for reading a workspace file. The viewer paints its own "Path not found"
/// state (with Retry) when the path is gone, and a name written from the wrong
/// root (`agent/src/x.rs` for `crates/agent/src/x.rs`) falls back to the
/// `@`-mention file index, the same miss the prose-path reveal answers.
async function openWorkspaceLink(href) {
  const root = await panelRoot();
  const path = workspaceLinkPath(root, href);
  if (!path) {
    showToast(`That link isn't a file in this workspace: ${href}`, "info");
    return;
  }
  // A panel opened onto a never-loaded tree would show its empty state over a
  // workspace that has files; the viewer's own load does not fetch the tree.
  if (!state.projectTree && !state.projectTreeLoading && !state.projectTreeError) {
    loadProjectTree();
  }
  if (await loadProjectFile(path)) return;
  const indexed = indexedPathMatch(await workspaceFileIndex(), path);
  if (indexed && indexed !== path) {
    state.projectFileError = null;
    await loadProjectFile(indexed);
  }
}

/// A ⌘/Ctrl-click on a workspace link reveals the file in the platform file
/// manager — the prose-path surface's answer, for a link that named a file.
async function revealWorkspaceLink(href) {
  const root = await panelRoot();
  const path = workspaceLinkPath(root, href);
  if (!path) {
    showToast(`That link isn't a file in this workspace: ${href}`, "info");
    return;
  }
  const result = await revealTranscriptPath(root, path);
  if (result.outside) {
    showToast(`That link isn't a file in this workspace: ${href}`, "info");
    return;
  }
  if (result.error) {
    showToast(`Couldn't reveal file: ${String(result.error?.message ?? result.error)}`, "error");
  }
}

/// Capture-phase so a link is claimed before any ancestor's own click handling
/// (a card row that selects a thread, say) can act on the same click.
export function installLinkMenu() {
  document.addEventListener(
    "click",
    (event) => {
      if (event.defaultPrevented) return;
      const anchor = event.target?.closest?.("a[href]");
      if (!anchor) return;
      const href = anchor.getAttribute("href") || "";
      const modified = event.metaKey || event.ctrlKey || event.shiftKey || event.altKey;
      if (isWebLink(href)) {
        event.preventDefault();
        if (modified) {
          openInBrowser(href);
          return;
        }
        if (isLoopbackLink(href) && state.canvasEnabled) {
          openUrlInCanvas(href);
          return;
        }
        openInBrowser(href);
        return;
      }
      // A schemeless href has no window and no page to fall back on: the shell
      // simply swallows it, which is the dead click. Claim it either way, and
      // hand the ones no workspace file answers a toast so the click says why.
      if (!isWorkspaceLink(href)) return;
      event.preventDefault();
      if (modified) {
        revealWorkspaceLink(href);
        return;
      }
      openWorkspaceLink(href);
    },
    true,
  );
  document.addEventListener(
    "auxclick",
    (event) => {
      if (event.button !== 1 || event.defaultPrevented) return;
      const anchor = event.target?.closest?.("a[href]");
      const href = anchor?.getAttribute("href") || "";
      if (!isWebLink(href)) return;
      event.preventDefault();
      openInBrowser(href);
    },
    true,
  );
  document.addEventListener(
    "contextmenu",
    (event) => {
      const anchor = event.target?.closest?.("a[href]");
      if (!anchor) return;
      const href = anchor.getAttribute("href") || "";
      if (!isWebLink(href)) return;
      event.preventDefault();
      event.stopPropagation();
      const point = event.clientX || event.clientY
        ? { x: event.clientX, y: event.clientY }
        : menuPoint(anchor);
      openLinkMenu(anchor, href, point);
    },
    true,
  );
}

export const clicks = {
  "link-open-browser"({ target }) {
    openInBrowser(target.dataset.url || "");
  },

  async "link-open-canvas"({ target }) {
    await openUrlInCanvas(target.dataset.url || "");
  },

  async "link-copy"({ target }) {
    const url = target.dataset.url || "";
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      showToast("Link copied.", "good");
    } catch (error) {
      showToast(`Couldn't copy link: ${String(error?.message ?? error)}`, "error");
    }
  },

  /// A workspace path in prose (`lib/markdown.js` tags it): a click reveals it
  /// in the platform file manager; ⌘/Ctrl-click copies the absolute path. The
  /// tool-row chips and the Explorer stay the surfaces that open a file's
  /// contents — this one answers "where is that file".
  async "reveal-file-path"({ event, target }) {
    const raw = target.dataset.path || "";
    const root = await panelRoot();
    if (event?.metaKey || event?.ctrlKey) {
      const copyable = copyablePath(root, raw);
      if (!copyable) {
        showToast(`That path is outside this session's workspace: ${raw}`, "info");
        return;
      }
      try {
        await navigator.clipboard.writeText(copyable);
        showToast("Path copied.", "good");
      } catch (error) {
        showToast(`Couldn't copy path: ${String(error?.message ?? error)}`, "error");
      }
      return;
    }
    const result = await revealTranscriptPath(root, raw);
    if (result.outside) {
      showToast(`That path is outside this session's workspace: ${raw}`, "info");
      return;
    }
    if (result.error) {
      showToast(`Couldn't reveal file: ${String(result.error?.message ?? result.error)}`, "error");
    }
  },
};
