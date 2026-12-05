import { test } from "node:test";
import assert from "node:assert/strict";
import { desktopTargets, macosBundle, releaseState, resolveRelease, shipsCli, tagForVersion } from "./plan-release.mjs";

const stub = (status, body) => async () => ({
  status,
  ok: status >= 200 && status < 300,
  json: async () => body,
  text: async () => JSON.stringify(body),
});

test("the tag is spelled v<version>", () => {
  assert.equal(tagForVersion("0.5.2"), "v0.5.2");
});

test("a first release builds", () => {
  const decision = resolveRelease({ version: "0.5.2", release: "none" });
  assert.equal(decision.tag, "v0.5.2");
  assert.equal(decision.shouldBuild, true);
});

test("an existing draft builds again so it can be finished", () => {
  const decision = resolveRelease({ version: "0.5.2", release: "draft" });
  assert.equal(decision.shouldBuild, true);
  assert.match(decision.reason, /draft/);
});

test("a published version is spent, so a digest without a bump builds nothing", () => {
  const decision = resolveRelease({ version: "0.5.2", release: "published" });
  assert.equal(decision.shouldBuild, false);
  assert.match(decision.reason, /bump-version/);
});

test("an operator can force a published version to rebuild", () => {
  assert.equal(resolveRelease({ version: "0.5.2", release: "published", force: true }).shouldBuild, true);
});

test("a requested tag that disagrees with the manifest is refused", () => {
  assert.throws(
    () => resolveRelease({ version: "0.5.2", requestedTag: "v0.5.1", release: "none" }),
    /does not match package.json version/,
  );
});

test("a requested tag that agrees is accepted", () => {
  assert.equal(resolveRelease({ version: "0.5.2", requestedTag: "v0.5.2", release: "none" }).tag, "v0.5.2");
});

test("a missing release object reads as none, not as an error", async () => {
  const state = await releaseState({ tag: "v0.5.2", repository: "o/r", token: "t", fetchImpl: stub(404, {}) });
  assert.equal(state, "none");
});

test("a draft and a published release are distinct states", async () => {
  const draft = await releaseState({ tag: "v0.5.2", repository: "o/r", token: "t", fetchImpl: stub(200, { draft: true }) });
  const published = await releaseState({ tag: "v0.5.2", repository: "o/r", token: "t", fetchImpl: stub(200, { draft: false }) });
  assert.equal(draft, "draft");
  assert.equal(published, "published");
});

test("an API failure surfaces instead of guessing a release state", async () => {
  await assert.rejects(
    releaseState({ tag: "v0.5.2", repository: "o/r", token: "t", fetchImpl: stub(500, { message: "boom" }) }),
    /Release lookup failed/,
  );
});

test("the desktop matrix carries macOS first, then the shells that need no Apple credentials", () => {
  assert.deepEqual(desktopTargets({ macos: true }).map((entry) => entry.target), [
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
  ]);
});

test("a credentials-free release drops only the macOS desktop bundle", () => {
  assert.deepEqual(desktopTargets({ macos: false }).map((entry) => entry.target), [
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
  ]);
});

test("a macOS-only rehearsal builds the one target that carries the signing gate", () => {
  assert.deepEqual(desktopTargets({ onlyMacos: true }).map((entry) => entry.platform), ["macos-15"]);
});

test("a macOS-only rehearsal with no Apple credentials builds nothing, rather than the other shells", () => {
  assert.deepEqual(desktopTargets({ macos: false, onlyMacos: true }), []);
});

test("the CLI archives ship unless the run is a rehearsal", () => {
  assert.equal(shipsCli({}), true);
  assert.equal(shipsCli({ onlyMacos: true }), false);
  assert.equal(shipsCli({ desktopOnly: true }), false);
  assert.equal(shipsCli({ onlyMacos: true, desktopOnly: true }), false);
});

test("the bundle follows the credential set, because a publish passes no inputs", () => {
  assert.equal(macosBundle({ appleCredentials: true }), true);
  assert.equal(macosBundle({ appleCredentials: false }), false);
  assert.equal(macosBundle({ appleCredentials: true, skipMacos: true }), false);
});
