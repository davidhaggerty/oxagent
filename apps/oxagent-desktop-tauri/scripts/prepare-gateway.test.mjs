import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, utimesSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const script = process.env.PREPARE_GATEWAY_TEST_SCRIPT ||
  fileURLToPath(new URL("./prepare-gateway.sh", import.meta.url));

function fixture(run) {
  const root = mkdtempSync(path.join(tmpdir(), "oxagent-gateway-prepare-test-"));
  try {
    const app = path.join(root, "apps/oxagent-desktop-tauri");
    for (const directory of ["scripts", "bin", "target/release", "crates",
      "apps/oxagent-desktop-tauri/scripts", "apps/oxagent-desktop-tauri/src",
      "apps/oxagent-desktop-tauri/dist",
      "apps/oxagent-desktop-tauri/src-tauri/resources"]) {
      mkdirSync(path.join(root, directory), { recursive: true });
    }
    const gateway = path.join(root, "target/release/oxagent");
    const staged = path.join(app, "src-tauri/resources/oxagent");
    const log = path.join(root, "signed.json");
    const preflightLog = path.join(root, "preflight.json");
    const cargoLog = path.join(root, "cargo.log");
    const identity = "Developer ID Application: Release Fixture";
    const binary = '#!/usr/bin/env node\nrequire("node:fs").writeFileSync(process.env.PREFLIGHT_TEST_LOG, JSON.stringify({args:process.argv.slice(2), profile:process.env.OXAGENT_CONFIG_DIR})); process.exit(Number(process.env.PREFLIGHT_TEST_STATUS || 0));\n';
    writeFileSync(gateway, binary, { mode: 0o755 });
    writeFileSync(staged, binary, { mode: 0o755 });
    writeFileSync(path.join(app, "src/third-party-notices.txt"), "notice fixture");
    writeFileSync(path.join(root, "scripts/prepare-release-resources.mjs"), "");
    writeFileSync(path.join(app, "scripts/prepare-gateway.sh"), readFileSync(script));
    writeFileSync(path.join(root, "bin/codesign"),
      '#!/usr/bin/env node\nrequire("node:fs").writeFileSync(process.env.SIGN_TEST_LOG, JSON.stringify(process.argv.slice(2)));\n',
      { mode: 0o755 });
    // A release build stub: records the call and leaves a renewed binary, so
    // the reuse path can prove cargo never ran.
    writeFileSync(path.join(root, "bin/cargo"),
      '#!/usr/bin/env node\nconst fs=require("node:fs");fs.appendFileSync(process.env.CARGO_TEST_LOG,"cargo\\n");fs.copyFileSync(process.env.CARGO_TEST_SOURCE,process.env.CARGO_TEST_BINARY);fs.chmodSync(process.env.CARGO_TEST_BINARY,0o755);\n',
      { mode: 0o755 });
    const env = { ...process.env, PATH: `${path.join(root, "bin")}:${process.env.PATH}`,
      OXAGENT_DEV_SKIP_BUILD: "", OXAGENT_GATEWAY_BINARY: gateway,
      OXAGENT_CONFIG_DIR: path.join(root, "operator-profile"),
      APPLE_SIGNING_IDENTITY: identity, SIGN_TEST_LOG: log, PREFLIGHT_TEST_LOG: preflightLog,
      PREFLIGHT_TEST_STATUS: "0", CARGO_TEST_LOG: cargoLog,
      CARGO_TEST_SOURCE: staged, CARGO_TEST_BINARY: gateway };
    const invoke = (overrides = {}) => execFileSync("sh", [path.join(app, "scripts/prepare-gateway.sh")], {
      env: { ...env, ...overrides }, stdio: "pipe",
    });
    run({ root, app, gateway, staged, log, preflightLog, cargoLog, identity, binary, env, invoke });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("release staging checks the target profile and signs before app packaging", () => fixture((f) => {
  f.invoke();
  assert.equal(readFileSync(f.staged, "utf8"), f.binary);
  assert.deepEqual(JSON.parse(readFileSync(f.preflightLog)), {
    args: ["config", "check"], profile: f.env.OXAGENT_CONFIG_DIR,
  });
  assert.deepEqual(JSON.parse(readFileSync(f.log)),
    ["--force", "--options", "runtime", "--timestamp", "--sign", f.identity, f.staged]);
}));

test("failed preflight prevents staging and never runs migration", () => fixture((f) => {
  writeFileSync(f.staged, "keep existing resource");
  assert.throws(() => f.invoke({ PREFLIGHT_TEST_STATUS: "1" }), (error) => {
    assert.match(error.stderr.toString(), /BLOCKED/);
    return true;
  });
  assert.equal(readFileSync(f.staged, "utf8"), "keep existing resource");
  assert.deepEqual(JSON.parse(readFileSync(f.preflightLog)).args, ["config", "check"]);
}));

test("skip-build path still checks its existing binary", () => fixture((f) => {
  assert.throws(() => f.invoke({ OXAGENT_GATEWAY_BINARY: "", OXAGENT_DEV_SKIP_BUILD: "1",
    PREFLIGHT_TEST_STATUS: "1" }), (error) => {
    assert.match(error.stderr.toString(), /BLOCKED/);
    return true;
  });
  assert.deepEqual(JSON.parse(readFileSync(f.preflightLog)).args, ["config", "check"]);
}));

test("a byte-identical frontend build reuses the gateway; a changed one rebuilds", () => fixture((f) => {
  const distIndex = path.join(f.app, "dist/index.html");
  // `npm run web:build` rewrites identical assets with fresh mtimes; push the
  // marker into the future so second-granularity mtime checks cannot blur.
  const freshMtime = (offsetSeconds) => {
    const when = new Date(Date.now() + offsetSeconds * 1000);
    utimesSync(distIndex, when, when);
  };
  const invoke = (overrides = {}) => f.invoke({ OXAGENT_GATEWAY_BINARY: "", ...overrides }).toString();
  writeFileSync(distIndex, "frontend fixture");
  freshMtime(5);
  invoke();
  assert.equal(readFileSync(f.cargoLog, "utf8"), "cargo\n");
  freshMtime(10);
  const reused = invoke();
  assert.match(reused, /Using existing release binary/);
  assert.equal(readFileSync(f.cargoLog, "utf8"), "cargo\n");
  writeFileSync(distIndex, "frontend fixture v2");
  freshMtime(15);
  invoke();
  assert.equal(readFileSync(f.cargoLog, "utf8"), "cargo\ncargo\n");
}));
