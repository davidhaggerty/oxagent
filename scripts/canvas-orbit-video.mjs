#!/usr/bin/env node
/// canvas-orbit-video — capture N live HTML pages while a pointer drag orbits
/// each through one full turn, and cut them into ONE side-by-side video with
/// labels. The agent-callable form of the pagoda workflow: benchmark artifacts,
/// dev-server pages, anything a headless Chromium can load.
///
/// Usage:
///   node scripts/canvas-orbit-video.mjs --out out.mp4 \
///     --label "GLM 5.3 Flash=artifacts/glm/pagoda.html" \
///     --label "GPT-6.1 Sol=https://127.0.0.1:4173/pagoda.html" \
///     [--seconds 9] [--fps 20] [--panel-width 640] [--panel-height 384] \
///     [--viewport-width 1000] [--viewport-height 600] [--settle-ms 12000] \
///     [--browser /path/to/chrome] [--keep-frames]
///
/// Requirements: a Playwright-cache chrome-headless-shell (discovered like the
/// render check — or pass --browser / OXAGENT_RENDER_CHECK_BROWSER) and ffmpeg
/// on PATH. Node >= 22 (built-in WebSocket). No npm dependencies.
///
/// Labels: `NAME=SOURCE` where SOURCE is an .html file path or an http(s) URL.
/// Each panel is one full 360° turn driven by a real pointer drag, so the cut
/// loops cleanly; captures are resampled to a COMMON FRAME COUNT (not a common
/// wall-clock rate) so panels stay in step even when pages repaint at wildly
/// different speeds.
///
/// Exit codes: 0 rendered; 2 bad arguments; 3 no browser found; 4 ffmpeg
/// missing; 5 a capture failed.

import { spawn, spawnSync } from "node:child_process";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  rmSync, writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const ARG_DEFAULTS = {
  out: "canvas-orbit.mp4", seconds: 9, fps: 20,
  panelWidth: 640, panelHeight: 384,
  viewportWidth: 1000, viewportHeight: 600, settleMs: 12000,
  browser: process.env.OXAGENT_RENDER_CHECK_BROWSER || "", keepFrames: false,
};
const PANELS = [];

function parseArgs(argv) {
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const value = () => {
      const next = argv[index + 1];
      if (next === undefined) fail(2, `--${arg.replace(/^--/, "")} needs a value`);
      index += 1;
      return next;
    };
    if (arg === "--out") ARG_DEFAULTS.out = value();
    else if (arg === "--label") {
      const raw = value();
      const split = raw.indexOf("=");
      if (split <= 0) fail(2, `--label must be "NAME=SOURCE", got: ${raw}`);
      PANELS.push({ name: raw.slice(0, split), source: raw.slice(split + 1) });
    } else if (arg === "--seconds") ARG_DEFAULTS.seconds = Number(value());
    else if (arg === "--fps") ARG_DEFAULTS.fps = Number(value());
    else if (arg === "--panel-width") ARG_DEFAULTS.panelWidth = Number(value());
    else if (arg === "--panel-height") ARG_DEFAULTS.panelHeight = Number(value());
    else if (arg === "--viewport-width") ARG_DEFAULTS.viewportWidth = Number(value());
    else if (arg === "--viewport-height") ARG_DEFAULTS.viewportHeight = Number(value());
    else if (arg === "--settle-ms") ARG_DEFAULTS.settleMs = Number(value());
    else if (arg === "--browser") ARG_DEFAULTS.browser = value();
    else if (arg === "--keep-frames") ARG_DEFAULTS.keepFrames = true;
    else if (arg === "--help" || arg === "-h") {
      console.log(readFileSync(new URL(import.meta.url), "utf8").split("/// ")[1] ?? "");
      process.exit(0);
    } else fail(2, `unknown argument: ${arg}`);
  }
  if (PANELS.length < 1) fail(2, "at least one --label NAME=SOURCE is required");
  if (PANELS.length > 4) fail(2, "at most 4 panels fit a row");
}

function fail(code, message) {
  console.error(`canvas-orbit-video: ${message}`);
  process.exit(code);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/// Newest chrome-headless-shell in the shared Playwright cache, or an explicit
/// override. Same discovery policy as the render check (no hardcoded builds).
function findBrowser(explicit) {
  if (explicit) {
    if (existsSync(explicit)) return explicit;
    fail(3, `--browser points at a missing binary: ${explicit}`);
  }
  const home = process.env.HOME || "";
  const cache = join(home, process.platform === "darwin"
    ? "Library/Caches/ms-playwright" : ".cache/ms-playwright");
  let newest = null;
  try {
    for (const entry of readdirSync(cache)) {
      const version = Number(entry.replace(/^chromium_headless_shell-/, ""));
      if (!Number.isFinite(version)) continue;
      for (const platform of readdirSync(join(cache, entry))) {
        const binary = join(cache, entry, platform, "chrome-headless-shell");
        if (existsSync(binary)) newest = newest && newest.version >= version
          ? newest : { version, binary };
      }
    }
  } catch {
    // fall through to the explicit error below
  }
  if (!newest) {
    fail(3, "no chrome-headless-shell found — install one with "
      + "`npx playwright install chromium` or pass --browser /path");
  }
  return newest.binary;
}

function freePort() {
  return new Promise((resolvePromise, rejectPromise) => {
    const server = createServer();
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolvePromise(port));
    });
    server.on("error", rejectPromise);
  });
}

function launchBrowser(binary, profileDir, port) {
  const child = spawn(binary, [
    "--headless", "--disable-gpu", "--no-first-run", "--disable-extensions",
    "--allow-file-access-from-files", "--mute-audio",
    `--remote-debugging-port=${port}`, `--user-data-dir=${profileDir}`,
    "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  child.stderr.on("data", () => {});
  return child;
}

async function connectTarget(port, connectTimeoutMs) {
  const deadline = Date.now() + connectTimeoutMs;
  let page;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      const targets = await response.json();
      page = targets.find((entry) => entry.type === "page");
      if (page) break;
    } catch {
      // browser still starting
    }
    await sleep(200);
  }
  if (!page) fail(5, "the browser never exposed a page target");
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolvePromise, rejectPromise) => {
    socket.addEventListener("open", resolvePromise);
    socket.addEventListener("error", () => rejectPromise(new Error("cdp socket failed")));
  });
  let messageId = 0;
  const pending = new Map();
  const frames = []; // filled by the screencast collector
  let frameWaiters = [];
  const consoleLines = [];
  socket.addEventListener("message", (event) => {
    const payload = JSON.parse(event.data);
    if (payload.id && pending.has(payload.id)) {
      pending.get(payload.id)(payload.result ?? payload.error);
      pending.delete(payload.id);
      return;
    }
    if (payload.method === "Page.screencastFrame") {
      const { data, sessionId } = payload.params;
      frames.push(data);
      socket.send(JSON.stringify({
        id: ++messageId, method: "Page.screencastFrameAck", params: { sessionId },
      }));
      const waiter = frameWaiters;
      frameWaiters = [];
      for (const resolveWaiter of waiter) resolveWaiter();
    }
    if (payload.method === "Runtime.exceptionThrown") {
      const details = payload.params.exceptionDetails;
      consoleLines.push(`${details.text} ${details.exception?.description ?? ""}`.trim());
    }
  });
  const send = (method, params = {}) => {
    messageId += 1;
    socket.send(JSON.stringify({ id: messageId, method, params }));
    return new Promise((resolvePromise) => pending.set(messageId, resolvePromise));
  };
  return {
    socket, frames, consoleLines,
    send,
    nextFrame() {
      if (frames.length) return Promise.resolve();
      return new Promise((resolvePromise) => frameWaiters.push(resolvePromise));
    },
    close() { socket.close(); },
  };
}

/// One panel = one fresh browser: a heavy page can wedge the renderer for every
/// page captured after it in the same process, so each capture owns its whole
/// process timeline (launch → connect → orbit → teardown).
async function capturePanel(browser, { source, name }, workDir, index, options) {
  const port = await freePort();
  const profileDir = mkdtempSync(join(tmpdir(), "canvas-orbit-profile-"));
  const child = launchBrowser(browser, profileDir, port);
  const page = await connectTarget(port, 30000);
  try {
    return await captureOrbit(page, { source, name }, workDir, index, options);
  } finally {
    page.close();
    child.kill();
    // Chrome keeps writing the profile for a beat after SIGTERM; wait it out,
    // and treat a leaked profile dir as harmless (tmp reclaim) rather than
    // letting rmSync fail a capture that already succeeded.
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 1500);
      child.once("exit", () => {
        clearTimeout(timer);
        resolve();
      });
    });
    try {
      rmSync(profileDir, { recursive: true, force: true });
    } catch {
      // ignored: the frames are already written to the frames work dir
    }
  }
}

async function captureOrbit(page, { source, name }, workDir, index, options) {
  const fileUrl = source.startsWith("http") ? source
    : `file://${resolve(source).split("/").map((part, index) => (index === 0 ? part : encodeURIComponent(part))).join("/")}`;
  await page.send("Runtime.enable");
  await page.send("Page.enable");
  await page.send("Emulation.setDeviceMetricsOverride", {
    width: options.viewportWidth, height: options.viewportHeight,
    deviceScaleFactor: 1, mobile: false,
  });
  await page.send("Page.navigate", { url: fileUrl });
  // Heavy voxel scenes spend their first seconds building instanced meshes;
  // a fixed settle is the honest floor, then wait for a canvas to exist.
  await sleep(options.settleMs);
  await page.send("Runtime.evaluate", {
    expression: "!!document.querySelector('canvas')",
    returnByValue: true,
  });
  if (name) {
    await page.send("Runtime.evaluate", { expression: `
      (() => {
        const pill = document.createElement('div');
        pill.textContent = ${JSON.stringify(name)};
        Object.assign(pill.style, {
          position: 'fixed', top: '10px', left: '50%', transform: 'translateX(-50%)',
          padding: '7px 16px', borderRadius: '999px', zIndex: 2147483647,
          font: '600 17px -apple-system, system-ui, sans-serif', whiteSpace: 'nowrap',
          color: '#e6edf3', background: 'rgba(13,17,23,0.86)',
          border: '1px solid #30363d', pointerEvents: 'none',
        });
        document.body.append(pill);
      })()` });
    await sleep(350);
  }
  page.frames.length = 0;
  await page.send("Page.startScreencast", {
    format: "png", maxWidth: options.viewportWidth,
    maxHeight: options.viewportHeight, everyNthFrame: 1,
  });
  const startedAt = Date.now();
  // One drag of one viewport width is one full turn for OrbitControls
  // (2π over clientWidth) — the property that makes the cut loop cleanly.
  const centerX = options.viewportWidth / 2;
  const y = Math.round(options.viewportHeight * 0.55);
  await page.send("Input.dispatchMouseEvent", {
    type: "mousePressed", x: centerX, y, button: "left", buttons: 1, clickCount: 1,
  });
  const steps = Math.max(60, Math.round(options.seconds * 30));
  for (let step = 0; step <= steps; step += 1) {
    const x = centerX - options.viewportWidth / 2 + (step / steps) * options.viewportWidth;
    // Fire without awaiting the response: a janky page makes each round trip
    // arbitrarily slow, and the drag must take `seconds`, not page jank. The
    // messages stay ordered on the socket, and pacing below sets the tempo.
    page.send("Input.dispatchMouseEvent", {
      type: "mouseMoved", x, y, button: "left", buttons: 1,
    });
    await sleep(1000 / 30);
  }
  await page.send("Input.dispatchMouseEvent", {
    type: "mouseReleased", x: centerX + options.viewportWidth / 2, y,
    button: "left", buttons: 0, clickCount: 1,
  });
  // Let damping settle so the tail frames are not a deceleration blur.
  await sleep(900);
  await page.send("Page.stopScreencast");
  const elapsed = (Date.now() - startedAt) / 1000;
  const dir = join(workDir, `panel-${index}`);
  mkdirSync(dir, { recursive: true });
  page.frames.forEach((data, index) => {
    writeFileSync(join(dir, `frame-${String(index + 1).padStart(4, "0")}.png`),
      Buffer.from(data, "base64"));
  });
  console.log(`  ${name}: ${page.frames.length} frames in ${elapsed.toFixed(1)}s`);
  return { dir, frames: page.frames.length };
}


/// Write `want` evenly spaced picks as `0001.png…` so ffmpeg's image2 demuxer
/// (%04d.png from 1) reads the panel directly.
function resample(sourceDir, targetDir, want) {
  const frames = readdirSync(sourceDir).filter((name) => name.endsWith(".png")).sort();
  if (frames.length < 2) fail(5, `${sourceDir} captured too few frames to cut`);
  mkdirSync(targetDir, { recursive: true });
  for (let index = 0; index < want; index += 1) {
    const pick = frames[Math.round((index * (frames.length - 1)) / (want - 1))];
    shutilCopy(join(sourceDir, pick), join(targetDir, `${String(index + 1).padStart(4, "0")}.png`));
  }
}

function shutilCopy(from, to) {
  writeFileSync(to, readFileSync(from));
}

function encode(panelDirs, options) {
  const inputs = panelDirs.flatMap((dir) => ["-framerate", String(options.fps), "-i", join(dir, "%04d.png")]);
  const scales = panelDirs.map((_, index) => `[${index}:v]scale=${options.panelWidth}:${options.panelHeight}:flags=lanczos[p${index}]`).join(";");
  const stack = `${panelDirs.map((_, index) => `[p${index}]`).join("")}hstack=inputs=${panelDirs.length}[v]`;
  const result = spawnSync("ffmpeg", [
    "-y", "-loglevel", "error", ...inputs,
    "-filter_complex", `${scales};${stack}`, "-map", "[v]",
    "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "20",
    "-movflags", "+faststart", options.out,
  ], { stdio: ["ignore", "ignore", "inherit"] });
  if (result.status !== 0) fail(4, "ffmpeg failed — is it installed and on PATH?");
}

function main() {
  parseArgs(process.argv.slice(2));
  const browser = findBrowser(ARG_DEFAULTS.browser);
  // Fail fast with the right exit code when ffmpeg is absent; the encode itself
  // re-runs ffmpeg and reports its stderr.
  const ffmpegProbe = spawnSync("ffmpeg", ["-version"], { stdio: "ignore" });
  if (ffmpegProbe.error || ffmpegProbe.status !== 0) {
    fail(4, "ffmpeg is required on PATH");
  }
  (async () => {
    const workDir = mkdtempSync(join(tmpdir(), "canvas-orbit-frames-"));
    const captured = [];
    for (const [index, panel] of PANELS.entries()) {
      const { dir, frames } = await capturePanel(browser, panel, workDir, index, ARG_DEFAULTS);
      captured.push({ dir, frames, name: panel.name });
    }
    // Resample to a common count, floored so a slow-repainting page (deepseek
    // gave 28 screencast frames) still yields a watchable cut.
    const want = Math.max(80, Math.min(...captured.map((entry) => entry.frames)));
    const panelDirs = captured.map((entry, index) => {
      const dir = join(workDir, `cut-${index}`);
      resample(entry.dir, dir, want);
      return dir;
    });
    encode(panelDirs, ARG_DEFAULTS);
    console.log(`wrote ${resolve(ARG_DEFAULTS.out)} — ${PANELS.length} panels, `
      + `${want} frames @ ${ARG_DEFAULTS.fps} fps`);
    if (!ARG_DEFAULTS.keepFrames) {
      rmSync(workDir, { recursive: true, force: true });
    }
  })().catch((error) => fail(5, error?.stack || String(error)));
}

main();
