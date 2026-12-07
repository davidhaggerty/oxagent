// Embedded terminal — xterm.js wrapper over the Tauri PTY commands.
//
// LIVES OUTSIDE the reactive render cycle by design. xterm owns its own DOM
// (a canvas/handler stack) and its own scroll/caret state; running it through
// morphdom's diff would destroy focus, scroll, and partially-rendered frames
// on every render tick. So this module holds the live `Terminal` instance in a
// module-local Map, and `render/terminal.js` renders only the *chrome*
// (header bar, resize handle) — never the viewport itself.
//
// Lifecycle:
//   openTerminal(hostEl, cwd)  — mount xterm into hostEl, spawn the PTY,
//                                  wire channel events back into term.write.
//   closeTerminal()            — kill the PTY, dispose xterm.
//   fitTerminal()              — re-fit cols/rows after a resize.
//
// The channel-event shape mirrors `TerminalEvent` in src-tauri/src/main.rs:
//   { type: "output", id, bytes }   — term.write(uint8 bytes)
//   { type: "exited", id, code }    — render [exit N], mark closed
//   { type: "error", id, message } — render red banner

// xterm's JS (~280 kb minified) loads on the first openTerminal call — the
// terminal is a secondary surface and the startup chunk must not parse it.
// The stylesheet stays a static import: it is tiny, and mounting xterm without
// it already loaded would flash unstyled rows.
import "@xterm/xterm/css/xterm.css";
import { invoke, Channel } from "@tauri-apps/api/core";

// Module-local: the single live terminal session (id → state). Multi-tab
// terminals are a future enhancement; today there's one.
let session = null;

// Track whether we've already bound the global resize listener so re-opening
// doesn't stack handlers.
let resizeListenerBound = false;

// Keystrokes must reach the PTY in the order they were typed. Tauri runs each
// async command as its own task, so two fast keystrokes can take the pty
// writer's lock out of order and the shell receives scrambled input. One write
// in flight, strictly chained — keystrokes and paste share this queue.
const writeQueue = [];
let writeBusy = false;

// Shared encoder for paste + keystroke forwarding.
const encoder = new TextEncoder();

// openTerminal's spawn path awaits (dynamic import + spawn_terminal), so a
// second call arriving in that window would stack a second xterm and a second
// PTY in the same host. Concurrent calls share one open instead.
let openInFlight = null;

/// Forward one input string to the PTY, FIFO. The first write starts
/// immediately; while one is in flight the rest queue and drain in order. The
/// exited check runs at execution time so a burst queued just before `exit` is
/// dropped silently — keystrokes after the shell dies must not print
/// write-failure banners.
function writePty(id, text) {
  writeQueue.push({ id, bytes: Array.from(encoder.encode(text)) });
  drainWrites();
}

function drainWrites() {
  while (!writeBusy) {
    const next = writeQueue.shift();
    if (!next) return;
    // A write queued for a session that is gone (exited or replaced by a fresh
    // PTY) is dropped, not delivered to whoever holds the id now.
    if (!session || session.exited || session.id !== next.id) continue;
    writeBusy = true;
    invoke("write_terminal", { id: next.id, bytes: next.bytes })
      .catch((err) => {
        session?.term?.writeln?.(`\x1b[31mwrite failed: ${err}\x1b[0m`);
      })
      .then(() => {
        writeBusy = false;
        drainWrites();
      });
    return;
  }
}

function debounce(fn, ms) {
  let t;
  return (...args) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...args), ms);
  };
}

/// Push xterm's current grid to the pty when it differs from the last grid the
/// pty was told. One owner of the "the shell must know the width that is on
/// screen" invariant: the spawn seeds `session.cols/rows`, and both
/// `term.onResize` and the host's ResizeObserver funnel through here. The
/// dedup keeps a fit that changed nothing from spraying SIGWINCH at the shell.
function syncPtySize() {
  if (!session || session.exited || !session.id || !session.term) return;
  const { cols, rows } = session.term;
  if (!cols || !rows) return;
  if (cols === session.cols && rows === session.rows) return;
  session.cols = cols;
  session.rows = rows;
  invoke("resize_terminal", { id: session.id, cols, rows }).catch(() => {
    /* best-effort; a resize failure shouldn't kill the session */
  });
}

// Terminal palette, theme-aware (axe a11y baseline): xterm cannot resolve CSS
// variables — "var(--text)" silently renders as an invalid color and the
// default xterm palette takes over, whose ANSI red (#cd3131) fails contrast on
// the app's dark terminal panel (~3.3:1). Resolve the theme's text color from
// the computed style and ship full ANSI sets tuned per theme — every entry
// clears 4.5:1 against its theme's panel background.
function terminalPalette() {
  const light = document.documentElement.dataset.theme === "light";
  const styles = getComputedStyle(document.documentElement);
  const fallback = light ? "#1d1d1f" : "#ededf0";
  const foreground = (styles.getPropertyValue("--text") || "").trim() || fallback;
  return {
    background: "transparent",
    foreground,
    cursor: foreground,
    cursorAccent: light ? "#ffffff" : "#1b1b1d",
    selectionBackground: light ? "#b3d7ff" : "#3a4a5c",
    // ANSI 16. Reds are the contrast-critical entries (errors/warnings);
    // the rest mirror a terminal-classic hue wheel tuned to each background.
    black: light ? "#3a3a3c" : "#2e2e30",
    red: light ? "#a32020" : "#ef6a6a",
    green: light ? "#1a6b32" : "#5ec269",
    yellow: light ? "#8a5a00" : "#d7af5f",
    blue: light ? "#1f4fa0" : "#6ca4e8",
    magenta: light ? "#8a2e78" : "#d78ec8",
    cyan: light ? "#0f6660" : "#5fc6bd",
    white: light ? "#6a6a6e" : "#c8c8cc",
    brightBlack: light ? "#55555a" : "#8b9099",
    brightRed: light ? "#c03535" : "#ff8f8f",
    brightGreen: light ? "#228843" : "#84dd8d",
    brightYellow: light ? "#a97a1a" : "#ecd28f",
    brightBlue: light ? "#2f6bd0" : "#9cc4f2",
    brightMagenta: light ? "#aa4a97" : "#eab4de",
    brightCyan: light ? "#1a8680" : "#8adcd5",
    brightWhite: light ? "#2c2c2e" : "#f2f2f4",
  };
}

/**
 * Mount a terminal into `hostEl` and spawn a PTY at `cwd`.
 * Returns the terminal id, or null if Tauri APIs aren't available (web-only
 * test context without @tauri-apps/api mocked).
 */
export async function openTerminal(hostEl, cwd) {
  if (!hostEl) return null;
  if (openInFlight) return openInFlight;
  openInFlight = mountTerminal(hostEl, cwd).finally(() => {
    openInFlight = null;
  });
  return openInFlight;
}

async function mountTerminal(hostEl, cwd) {
  // If a session already exists, is mounted, AND still alive, just refit (e.g.
  // the user toggles closed then open again without the shell exiting).
  if (session && session.term && !session.exited) {
    session.fit.fit();
    return session.id;
  }
  // A shell that exited (user typed `exit`) is a dead session — re-opening must
  // spawn a fresh PTY instead of serving the stale id. Tear the old viewport
  // down first so two xterm instances don't stack inside the same host.
  if (session && session.term) {
    session.dispose?.();
    session.term.dispose();
    session = null;
  }

  const [{ Terminal }, { FitAddon }] = await Promise.all([
    import("@xterm/xterm"),
    import("@xterm/addon-fit"),
  ]);

  const term = new Terminal({
    cursorBlink: true,
    fontFamily: 'ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, monospace',
    fontSize: 12,
    scrollback: 5000,
    allowProposedApi: true,
    theme: terminalPalette(),
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(hostEl);
  fit.fit();
  // The grid the pty must OPEN on. This fit runs before onResize is wired
  // (that needs the session id), so xterm's own size change here is never
  // forwarded to anything: a shell left on the pty's 80x24 default draws its
  // prompt and echoed line against a width the screen does not have, and the
  // line editor's redraws land on the wrong rows — the command line garbles
  // into the prompt above it.
  const spawnCols = term.cols;
  const spawnRows = term.rows;

  // The palette is computed at mount; a theme flip mid-session must follow or
  // the terminal keeps the old theme's ANSI colors (stale light red on the
  // dark panel fails contrast at ~2.3:1 — axe caught exactly that). Watch the
  // documentElement's data-theme and re-apply the palette live.
  const themeObserver = new MutationObserver(() => {
    term.options.theme = terminalPalette();
  });
  themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });

  // Copy/paste/scroll keyboard shortcuts. Without attachCustomKeyEventHandler,
  // xterm consumes every keystroke for the PTY — so Cmd/Ctrl+C doesn't copy a
  // selection (it sends SIGINT instead), Cmd/Ctrl+V doesn't paste, and
  // Cmd/Ctrl+Up/Down don't scroll the scrollback. Returning false tells xterm
  // to let the browser handle the event (copy/paste/scroll), returning true
  // means xterm processes it (forwards to the PTY).
  term.attachCustomKeyEventHandler((event) => {
    if (event.type !== "keydown") return true;
    const mod = event.metaKey || event.ctrlKey;
    // Cmd/Ctrl+C with a selection → copy (browser handles); without a selection
    // → let xterm send SIGINT (the default terminal behavior).
    if (mod && event.key === "c" && term.hasSelection()) return false;
    // Cmd/Ctrl+V → paste from clipboard into the PTY.
    if (mod && event.key === "v") {
      event.preventDefault();
      navigator.clipboard.readText().then((text) => {
        if (text && id && !session.exited) {
          writePty(id, text);
        }
      }).catch(() => {});
      return false;
    }
    // Cmd/Ctrl+Up/Down → scroll the scrollback (don't send arrow keys to PTY).
    if (mod && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
      if (event.key === "ArrowUp") term.scrollLines(-10);
      else term.scrollLines(10);
      return false;
    }
    // Cmd/Ctrl+Home/End → scroll to top/bottom of scrollback.
    if (mod && event.key === "Home") { term.scrollToTop(); return false; }
    if (mod && event.key === "End") { term.scrollToBottom(); return false; }
    return true;
  });

  const channel = new Channel();
  let id = null;
  try {
    id = await invoke("spawn_terminal", {
      onEvent: channel,
      cwd: cwd || null,
      shell: null,
      cols: spawnCols,
      rows: spawnRows,
    });
  } catch (err) {
    term.writeln(`\x1b[31mFailed to spawn terminal: ${err}\x1b[0m`);
    return null;
  }

  // Wire channel events into the terminal.
  channel.onmessage = (event) => {
    if (!event) return;
    if (event.type === "output") {
      // xterm's write accepts a Uint8Array of raw bytes — preserves C0
      // control sequences, UTF-8 multibyte, and ANSI colors exactly as the
      // shell emitted them.
      term.write(new Uint8Array(event.bytes));
    } else if (event.type === "exited") {
      const code = event.code == null ? "" : ` ${event.code}`;
      term.writeln(`\x1b[2m[process exited${code}]\x1b[0m`);
      session = { ...session, exited: true };
      // The shell is gone: drop the registry entry so the session's pty fds
      // close here instead of leaking a master + reader for the life of the
      // window (a killed or self-exited shell leaves both behind).
      if (event.id) invoke("kill_terminal", { id: event.id }).catch(() => {
        /* already gone */
      });
    } else if (event.type === "error") {
      term.writeln(`\x1b[31m${event.message}\x1b[0m`);
    }
  };

  // Keystrokes → PTY stdin. onData gives us the raw string xterm decoded
  // (including escape sequences for arrow keys, Ctrl-C, etc.); writePty
  // encodes to UTF-8 bytes and forwards them FIFO — the exited gate runs at
  // execution time there, so typing after `exit` is dropped silently (a
  // write_terminal per keystroke against a dead PTY would print a red banner
  // for every key).
  const onDataDisposable = term.onData((str) => {
    if (!id) return;
    writePty(id, str);
  });

  // Kept for dispose: the host observer below covers panel animation, the drag
  // handle, and the composer growing — none of which fire a window resize.
  let sizeObserver = null;

  // cols/rows changes → PTY resize.
  const onResizeDisposable = term.onResize(() => syncPtySize());

  session = { id, term, fit, hostEl, exited: false, cols: spawnCols, rows: spawnRows };
  // The panel is normally still animating open while the spawn is in flight,
  // so xterm can fit again before the shell draws anything. Reconcile once
  // here: whatever grid the viewport settled on, the shell learns it before
  // the first prompt.
  syncPtySize();
  // Stash disposables so closeTerminal can tear down cleanly.
  session.dispose = () => {
    onDataDisposable.dispose();
    onResizeDisposable.dispose();
    themeObserver.disconnect();
    sizeObserver?.disconnect();
  };

  // Refit on window resize (debounced). The host element's size changes with
  // the panel; without this the terminal keeps stale cols/rows until the user
  // types.
  if (!resizeListenerBound) {
    const onResize = debounce(() => {
      if (session && session.fit) {
        try {
          session.fit.fit();
        } catch {
          /* fit can throw if the element is detached during close */
        }
      }
    }, 80);
    window.addEventListener("resize", onResize);
    resizeListenerBound = true;
  }

  // The host's own box also changes without a window resize: the open/close
  // height transition, the drag handle, and the composer growing all resize
  // the viewport. Observing the element is what keeps the shell's width equal
  // to the painted one through those. Debounced — a transition or drag
  // delivers a burst, and every fit reflows the whole buffer.
  if (typeof ResizeObserver === "function") {
    const fitHost = debounce(() => {
      if (!session || !session.fit) return;
      try {
        session.fit.fit();
      } catch {
        /* fit can throw if the element is detached during close */
      }
    }, 60);
    sizeObserver = new ResizeObserver(fitHost);
    sizeObserver.observe(hostEl);
  }

  term.focus();
  return id;
}

/** Kill the PTY and dispose xterm. Safe to call when no session is live. */
export async function closeTerminal() {
  // A close racing an in-flight open must not leave a zombie: the open's spawn
  // awaits would finish AFTER this close saw no session, leaving a live PTY and
  // a mounted xterm behind a shut panel. Await the open so there is a session
  // to tear down.
  if (openInFlight) {
    try {
      await openInFlight;
    } catch {
      /* the open failed; nothing to close */
    }
  }
  const current = session;
  if (!current) return;
  try {
    if (current.id) {
      await invoke("kill_terminal", { id: current.id });
    }
  } catch {
    /* the PTY may already be gone (shell exited) — ignore */
  }
  current.dispose?.();
  current.term.dispose();
  session = null;
}

/** Refit cols/rows to the current host element size. No-op if closed. */
export function fitTerminal() {
  if (session && session.fit) {
    try {
      session.fit.fit();
    } catch {
      /* element may be detached */
    }
  }
}

/**
 * Erase the terminal's buffer + scrollback in place, preserving the PTY.
 * xterm has no built-in "clear scrollback" button, and resetting by disposing
 * + re-spawning (the old approach) KILLED the PTY — a running foreground job
 * was terminated and the shell's cwd/env were lost, far outside what "Clear
 * scrollback" implies. term.reset() clears buffer + scrollback while the PTY
 * (and any running job) keeps going. No-op when nothing is mounted.
 */
export function clearTerminalReset() {
  if (session?.term) {
    session.term.reset();
  }
}

/** True if a live session is mounted (for the action handler's open/close decision). */
export function terminalIsActive() {
  return session !== null && !session.exited;
}
