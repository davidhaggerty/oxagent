#!/usr/bin/env node
// Drill: first use → first durable reply, at compact width (a11y +
// first-run lens). The catalog proved the two ENDS of this journey separately
// (the composer sends; a seeded thread renders history) and never the seam a
// new operator actually walks: an empty shell, a typed sentence, one reply,
// and the same pair again after a reload.
//
// Asserts:
//   1. Typing a sentence and pressing Enter produces exactly ONE outgoing
//      message (no duplicate echo, no silent second send).
//   2. One assistant reply lands and finishes (the fake provider's text is on
//      screen; no "still running" state left over).
//   3. Focus is never stranded on <body> — the composer or the transcript owns
//      it after the send.
//   4. No recovery CTA is offered, because nothing failed (no error banner, no
//      retry control).
//   5. A reload reopens the pair from history: one outgoing copy, the reply,
//      in that order.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL
// (see drills/README.md). --engine=webkit is the rendering-parity gate.

import { authHeaders, deleteSession, GATEWAY, launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const SENTENCE = "first reply probe: hello from a new operator";
const VIEWPORT = { width: 820, height: 700 };

const transcriptState = async (page) =>
  page.evaluate(() => {
    const users = [...document.querySelectorAll("#transcript .message.user .message-content")]
      .map((node) => node.textContent.trim());
    const replies = [...document.querySelectorAll("#transcript .message.assistant")]
      .map((node) => node.textContent.trim());
    const active = document.activeElement;
    return {
      users,
      replies,
      activeTag: active?.tagName || "none",
      activeIsBody: active === document.body,
      activeIsComposer: Boolean(active?.matches?.('textarea[data-input="draft"]')),
      errorBanner: Boolean(document.querySelector(".error-banner")),
      retryCta: Boolean(document.querySelector('[data-action="retry-failed"]')),
      selectedSession: localStorage.getItem("oxagent.selectedSession") || "",
    };
  });

const main = async () => {
  await probeGateway();
  const { browser, page } = await launchApp(null);
  let sessionId = "";
  const failureNote = (error) => {
    console.error("first-reply drill failed:", error.message);
    throw error;
  };
  try {
    // Compact width: this is the size a half-screen window gets, not the
    // 1440×900 every other drill measures.
    await page.setViewportSize(VIEWPORT);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('textarea[data-input="draft"]', { timeout: 20000 });

    const before = await transcriptState(page);
    check("a fresh shell starts with an empty transcript", before.users.length === 0 && before.replies.length === 0,
      JSON.stringify({ users: before.users.length, replies: before.replies.length }));

    // The whole journey is keyboard-driven: click once into the composer (a
    // first-run user does have a pointer), then type and press Enter.
    await page.locator('textarea[data-input="draft"]').click();
    await page.keyboard.type(SENTENCE, { delay: 15 });
    const typed = await page.evaluate(() => document.querySelector('textarea[data-input="draft"]')?.value || "");
    check("the typed sentence is in the composer before sending", typed === SENTENCE, typed.slice(0, 40));

    await page.keyboard.press("Enter");
    // Wait for the reply text, not a fixed sleep: the assertion is "a reply
    // arrived", and the fake provider answers in ~1s on this lane.
    await page.waitForFunction(
      () => /fake provider/i.test(document.querySelector("#transcript")?.textContent || ""),
      { timeout: 30000 },
    ).catch(() => {});

    const after = await transcriptState(page);
    check("exactly one outgoing message", after.users.filter((text) => text.includes("first reply probe")).length === 1,
      JSON.stringify(after.users));
    check("one assistant reply is visible", after.replies.some((text) => /fake provider/i.test(text)),
      after.replies.map((text) => text.slice(0, 30)).join(" | ").slice(0, 120));
    check("focus is not stranded on body", !after.activeIsBody, after.activeTag);
    check("no recovery CTA is offered (nothing failed)", !after.errorBanner && !after.retryCta,
      JSON.stringify({ errorBanner: after.errorBanner, retryCta: after.retryCta }));
    sessionId = after.selectedSession;

    // Durable BEFORE reopening: the visible reply must be in the gateway's own
    // history, not just the live DOM — otherwise "reopened" is measuring a
    // race, not persistence. (The app hydrates this endpoint on open.)
    let durable = false;
    for (let attempt = 0; attempt < 60 && !durable; attempt++) {
      const res = await fetch(`${GATEWAY}/api/v1/sessions/${encodeURIComponent(sessionId)}/history?limit=50`, {
        headers: authHeaders(),
      }).catch(() => null);
      if (res?.ok) durable = /fake provider/i.test(await res.text());
      if (!durable) await page.waitForTimeout(250);
    }
    check("the reply is durable in the gateway history before reopening", durable, `session ${sessionId}`);

    // Reopen: the pair must come back from persisted history, in order.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForFunction(
      () => /fake provider/i.test(document.querySelector("#transcript")?.textContent || ""),
      { timeout: 30000 },
    ).catch(() => {});
    const reopened = await transcriptState(page);
    const reopenedDiag = await page.evaluate(() => {
      const rows = [...document.querySelectorAll("#transcript .message")].map((node) => ({
        cls: node.className,
        text: (node.textContent || "").trim().slice(0, 60),
      }));
      return { rows, transcriptText: (document.querySelector("#transcript")?.textContent || "").slice(0, 200) };
    });
    check("reopened history keeps exactly one outgoing copy",
      reopened.users.filter((text) => text.includes("first reply probe")).length === 1,
      JSON.stringify(reopened.users));
    check("reopened history keeps the reply", reopened.replies.some((text) => /fake provider/i.test(text)),
      JSON.stringify(reopenedDiag.rows));
    const order = await page.evaluate(() => {
      const rows = [...document.querySelectorAll("#transcript .message")]
        .map((node) => (node.classList.contains("user") ? "user" : node.classList.contains("assistant") ? "assistant" : "other"));
      return rows;
    });
    const firstUser = order.indexOf("user");
    const firstReply = order.indexOf("assistant");
    check("the reply follows the message in the reopened transcript",
      firstUser !== -1 && firstReply !== -1 && firstUser < firstReply, JSON.stringify(order));
  } catch (error) {
    failureNote(error);
  } finally {
    await browser.close();
    if (sessionId) await deleteSession(sessionId).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "first-reply", viewport: VIEWPORT, checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("first-reply drill failed:", err.message);
  process.exit(1);
});
