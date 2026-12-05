import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { desktopTargets } from "./plan-release.mjs";

const workflow = readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8");

test("release builds only desktop installers and still signs updates", () => {
  assert.deepEqual(desktopTargets().map(({ bundle }) => bundle), ["dmg,app", "deb", "nsis"]);
  assert.doesNotMatch(workflow, /^  cli:|desktop_only|Sign and notarize macOS CLI/m);
  assert.match(workflow, /--bundles \$\{\{ matrix\.bundle \}\}/);
  assert.match(workflow, /Verify macOS distribution bundle/);
  assert.match(workflow, /TAURI_SIGNING_PRIVATE_KEY: \$\{\{ secrets\.TAURI_SIGNING_PRIVATE_KEY \}\}/);
  assert.match(workflow, /package-source\.mjs/);
});
