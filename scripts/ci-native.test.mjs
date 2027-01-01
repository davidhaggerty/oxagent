import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

function workflow(name) {
  return readFileSync(new URL(`../.github/workflows/${name}.yml`, import.meta.url), "utf8");
}

test("minimal CI can collect all native Rust failures without desktop builds", () => {
  const minimal = workflow("ci-min");
  assert.match(minimal, /tests:\s+description: [^\n]+\s+type: boolean\s+default: false/);
  const rust = minimal.split("\n  rust:\n")[1].split("\n  shell:\n")[0];
  assert.match(rust, /platform: \[ubuntu-latest, windows-latest\]/);
  assert.match(rust, /if: inputs\.tests\s+run: cargo test --workspace --no-fail-fast/);
});

test("full release CI always tests every crate across all three platforms", () => {
  const full = workflow("ci");
  assert.match(full, /platform: \[ubuntu-latest, macos-latest, windows-latest\]/);
  assert.match(full, /- name: Test\s+run: cargo test --workspace --no-fail-fast/);
  assert.doesNotMatch(full, /continue-on-error:\s*true/);
});
