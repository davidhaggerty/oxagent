import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { missingSigningInputs } from "./check-release.mjs";

test("macOS release rejects absent Apple credentials and updater key", () => {
  assert.equal(missingSigningInputs("macOS", {}).length, 7);
});

test("development and ad-hoc identities cannot pass release preflight", () => {
  const environment = Object.fromEntries(["TAURI_SIGNING_PRIVATE_KEY", "APPLE_CERTIFICATE",
    "APPLE_CERTIFICATE_PASSWORD", "APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID"]
    .map(name => [name, "test-input"]));
  for (const identity of ["Apple Development: Example", "-"]) {
    assert.deepEqual(missingSigningInputs("macOS", {
      ...environment, APPLE_SIGNING_IDENTITY: identity,
    }), ["APPLE_SIGNING_IDENTITY must be Developer ID Application"]);
  }
  assert.deepEqual(missingSigningInputs("macOS", {
    ...environment, APPLE_SIGNING_IDENTITY: "Developer ID Application: Example",
  }), []);
});

test("other platforms still require the updater signing key", () => {
  assert.deepEqual(missingSigningInputs("Linux", {}), ["TAURI_SIGNING_PRIVATE_KEY"]);
});

test("version check rejects equal and newer bases", () => {
  const { version } = JSON.parse(readFileSync(new URL("../apps/oxagent-desktop-tauri/package.json", import.meta.url)));
  const check = base => spawnSync("bash", ["scripts/bump-version.sh", "--check", base], {
    cwd: new URL("../", import.meta.url),
  }).status;
  assert.equal(check("0.0.0"), 0);
  assert.equal(check(version), 1);
  assert.equal(check("999.0.0"), 1);
  assert.equal(check("invalid"), 1);
});
