#!/usr/bin/env node
import assert from "node:assert/strict";
import { createSession, deleteSession, ensureGrugProfile, gateway, launchApp } from "./lib.mjs";

await ensureGrugProfile();
const session = await createSession("Chat delegation overview");
const { browser, page } = await launchApp(session);
const pill = page.locator(".agents-pill");
const window = page.locator("#floatWindow-swarm");
const strip = page.locator(".chat-subagents");
async function fromPill() {
  await pill.locator("summary").click();
  await pill.getByRole("menuitem", { name: "Show delegations" }).click();
  await window.waitFor();
}
async function closeWindow() {
  await window.getByRole("button", { name: "Close Delegations" }).click();
  await window.waitFor({ state: "hidden" });
}
try {
  await pill.locator("summary").click();
  await pill.locator('[data-action="set-agents-mode"][data-value="on"]').click();
  const draft = page.locator('textarea[data-input="draft"]');
  await draft.fill("grug overview please");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.getByRole("tab", { name: "Run", exact: true }).waitFor({ timeout: 30000 });
  await fromPill();
  await window.getByRole("button", { name: "Stop", exact: true }).waitFor();
  assert.equal(await window.getByRole("region", { name: "Wave channel" }).count(), 0);
  await closeWindow();
  await page.locator('[data-action="command-window"]').first().click();
  await page.locator('#floatWindow-command [data-action="command-open-delegations"]').first().click();
  await window.waitFor();
  await window.getByText("Done", { exact: true }).waitFor({ timeout: 60000 });
  assert.equal(await window.getByRole("button", { name: "Stop", exact: true }).count(), 0);
  await closeWindow();
  const command = page.locator('#floatWindow-command [data-action="float-window-close"]');
  if (await command.isVisible()) await command.click();
  await strip.getByRole("button", { name: "Dismiss" }).click();
  await strip.waitFor({ state: "hidden" });
  await fromPill();
  await window.getByText("Done", { exact: true }).waitFor();
  await closeWindow();
  await page.reload();
  await strip.getByRole("button", { name: "Details" }).click();
  await window.getByText("Inspect the fixture as a grug overview worker").waitFor();
  assert.equal(await page.getByRole("tab", { name: "Run", exact: true }).count(), 0);
  const body = await (await gateway(`/api/v1/sessions/${session}/delegations`)).json();
  assert.equal(body.children.length, 1);
  assert.equal(body.children[0].status, "completed");
  console.log("LIVE VALIDATION PASSED: ordinary Grug send, live worker, Command Center, dismiss/reopen, and cold reload");
} catch (error) {
  console.error((await page.locator("body").innerText()).slice(-6500));
  const result = await gateway(`/api/v1/sessions/${session}/delegations`);
  console.error("saved workers:", (await result.json()).children?.map(({ title, status }) => ({ title, status })));
  throw error;
} finally {
  await browser.close();
  await deleteSession(session);
}
