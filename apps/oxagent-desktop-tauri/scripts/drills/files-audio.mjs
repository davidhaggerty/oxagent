#!/usr/bin/env node
// Drill: playing an audio file — the Explorer tab's viewer `<audio controls>`
// player (the right dock tab over the workspace tree + file viewer).
//
// Before the raw route admitted audio types, every `.wav` in the explorer
// answered "Binary file — preview not available." (the text route reports
// `binary: true` and no content, so there was nowhere to get the bytes). This
// walks the surface against a real gateway and a real workspace (a real
// decodable WAV and a real non-audio binary are seeded in the session's
// workspace before the app boots):
//
//   1. the explorer tree lists the audio file and a click opens the player —
//      a native `<audio controls>` over a blob URL (not a data URL, which
//      would put megabytes of base64 into an attribute the panel re-diffs on
//      every repaint);
//   2. the element really DECODES the bytes — `duration` finite and `error`
//      null, which a wrong MIME or truncated payload would fail;
//   3. a re-render mid-playback does NOT restart the track — the element node
//      is marked and seeked before the panel is re-patched, and both survive.
//      This is the one thing no unit test can settle: the panel renders
//      through morphdom, and a re-created element would reset playback;
//   4. a non-audio binary keeps the plain "Binary file" fallback.
//
// Playback itself is not asserted: headless engines gate `play()` behind a
// user gesture, and audible output is the operator's to confirm. What is
// asserted is that the bytes are decodable and that the element is not torn
// out from under a listener.
//
// Usage:
//   npm run drill:files-audio
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, gateway, launchApp, openSidePanelTab, probeGateway } from "./lib.mjs";

const WAV_NAME = "house beat.wav";
const BINARY_NAME = "archive.bin";

/// A real, decodable WAV: 1.5 s of a 440 Hz tone, 16-bit mono at 44.1 kHz.
/// Generated here rather than inlined so the fixture is obviously valid audio —
/// the point of the drill is that the BROWSER decodes what the route served.
/// A silent file would decode too, but a tone also proves the samples survive.
const SAMPLE_RATE = 44100;
const TONE_SECONDS = 1.5;
const TONE_HZ = 440;

function buildWav() {
  const samples = Math.round(SAMPLE_RATE * TONE_SECONDS);
  const dataBytes = samples * 2;
  const buffer = Buffer.alloc(44 + dataBytes);
  buffer.write("RIFF", 0);
  buffer.writeUInt32LE(36 + dataBytes, 4);
  buffer.write("WAVE", 8);
  buffer.write("fmt ", 12);
  buffer.writeUInt32LE(16, 16); // PCM chunk size
  buffer.writeUInt16LE(1, 20); // format: PCM
  buffer.writeUInt16LE(1, 22); // channels: mono
  buffer.writeUInt32LE(SAMPLE_RATE, 24);
  buffer.writeUInt32LE(SAMPLE_RATE * 2, 28); // byte rate
  buffer.writeUInt16LE(2, 32); // block align
  buffer.writeUInt16LE(16, 34); // bits per sample
  buffer.write("data", 36);
  buffer.writeUInt32LE(dataBytes, 40);
  for (let index = 0; index < samples; index += 1) {
    const amplitude = Math.sin((2 * Math.PI * TONE_HZ * index) / SAMPLE_RATE) * 12000;
    buffer.writeInt16LE(Math.round(amplitude), 44 + index * 2);
  }
  return buffer;
}

const WAV_BYTES = buildWav();

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[files-audio]", ...a);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/// Seed the session's workspace: the decodable WAV the player must render, and
/// a non-audio binary that must NOT be handed to an <audio>.
function seedWorkspace(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, WAV_NAME), WAV_BYTES);
  writeFileSync(join(root, BINARY_NAME), Buffer.from([0x00, 0x01, 0x00, 0x02, 0x00]));
}

/// Open the dock's Explorer tab and click a file in the tree — the viewer
/// beneath it is the audio player's surface.
async function openFromExplorer(page, fileName) {
  await openSidePanelTab(page, "explorer");
  await page.waitForSelector(`[data-action="select-explorer-file"][data-path="${fileName}"]`, {
    timeout: 15000,
  });
  await page.evaluate((name) => {
    document.querySelector(`[data-action="select-explorer-file"][data-path="${name}"]`)?.click();
  }, fileName);
  await page.waitForTimeout(1200);
}

/// The dock viewer's current state for the audio, read from the rendered
/// panel.
const filesPanelState = (page) =>
  page.evaluate(() => {
    const audio = document.querySelector("#inspectorPane audio.inspector-audio");
    return {
      text: document.querySelector("#inspectorPane")?.innerText || "",
      hasAudio: Boolean(audio),
      src: audio?.getAttribute("src") || "",
      controls: audio?.hasAttribute("controls") || false,
      autoplay: audio?.hasAttribute("autoplay") || false,
      preload: audio?.getAttribute("preload") || "",
      readyState: audio?.readyState ?? 0,
      duration: Number.isFinite(audio?.duration) ? audio.duration : null,
      error: audio?.error?.code ?? null,
      currentTime: audio?.currentTime ?? 0,
      // A JS property only survives if morphdom REUSED this node rather than
      // re-creating one — the assertion behind "a repaint does not restart
      // playback".
      marker: audio?.__drillMarker ?? null,
    };
  });

const main = async () => {
  await probeGateway();
  const sid = await createSession("files-audio drill");
  log("session", sid);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  const root = session.project_root;
  if (!existsSync(root)) throw new Error(`session project_root does not exist: ${root}`);
  seedWorkspace(root);
  log("seeded", root, `(${WAV_BYTES.length} byte wav)`);

  const { browser, page } = await launchApp(sid);
  try {
    // ── 1 & 2. The player renders and the browser decodes the bytes.
    await openFromExplorer(page, WAV_NAME);
    let state = await filesPanelState(page);
    check("an audio file opens the player instead of the binary fallback",
      state.hasAudio && !state.text.includes("Binary file"), state.text.slice(0, 120));
    check("the element is a native player (controls, no autoplay, metadata preload)",
      state.controls && !state.autoplay && state.preload === "metadata",
      JSON.stringify({ controls: state.controls, autoplay: state.autoplay, preload: state.preload }));
    check("the src is a blob URL, not a base64 data URL",
      state.src.startsWith("blob:"), state.src.slice(0, 48));
    check("the viewer shows the file's meta row",
      // formatBytes is the 1024-based family (one decimal below 10), so this
      // 132,344-byte fixture reads as "129 KB", never a raw byte count.
      state.text.includes("audio/wav") && state.text.includes("129 KB"),
      state.text);
    // Metadata loaded ⇒ the engine parsed the container and the samples, which
    // a wrong MIME or a truncated payload would not survive.
    check("the bytes decode (readyState ≥ 1 and a finite, positive duration)",
      state.readyState >= 1 && state.duration > 0,
      `readyState=${state.readyState} duration=${state.duration}`);
    check("no decode error is reported", state.error === null, `error=${state.error}`);

    await page.screenshot({ path: "/tmp/oxagent-files-audio/player.png", fullPage: true });
    log("screenshot: /tmp/oxagent-files-audio/player.png");

    // ── 3. A repaint mid-playback leaves the element (and its position) alone.
    const marked = await page.evaluate(() => {
      const audio = document.querySelector("#inspectorPane audio.inspector-audio");
      if (!audio) return null;
      audio.__drillMarker = "kept";
      // Seeking needs no user gesture, unlike play() — and a seek is exactly
      // what a re-created element would lose.
      audio.currentTime = 1;
      return { marker: audio.__drillMarker, currentTime: audio.currentTime };
    });
    check("the element accepts a seek before the repaint",
      marked?.marker === "kept" && marked.currentTime >= 0.9, JSON.stringify(marked));

    // Two full panel re-patches while the file plays: the Explorer tab's own
    // Refresh re-composes the panel HTML (and re-fetches the tree — under the
    // old left-sidebar explorer this was a mode toggle; the dock's equivalent
    // re-render is the Refresh button). morphdom must keep the playing
    // element through both.
    for (let round = 0; round < 2; round += 1) {
      await page.evaluate(() => {
        document.querySelector('[data-action="refresh-project-tree"]')?.click();
      });
      await page.waitForTimeout(800);
    }
    await page.waitForTimeout(600);

    state = await filesPanelState(page);
    check("the audio element survives the repaint as the SAME node",
      state.marker === "kept", `marker=${state.marker}`);
    check("its playback position survives too (no restart mid-listen)",
      state.currentTime >= 0.9, `currentTime=${state.currentTime}`);

    // ── 4. A non-audio binary keeps the plain fallback.
    await openFromExplorer(page, BINARY_NAME);
    state = await filesPanelState(page);
    check("a non-audio binary still reads as unavailable",
      !state.hasAudio && state.text.includes("Binary file"), state.text);
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((result) => !result.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("LIVE VALIDATION FAILED");
    process.exit(1);
  }
  console.log("LIVE VALIDATION PASSED");
};

main().catch((error) => {
  console.error("[files-audio] FAILED:", error?.message || error);
  process.exit(1);
});