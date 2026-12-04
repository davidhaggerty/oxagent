import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const revision = "a".repeat(40);
const script = new URL("./prepare-release-resources.mjs", import.meta.url);

function fixture(t) {
  const root = mkdtempSync(path.join(tmpdir(), "oxagent-release-resources-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const app = path.join(root, "apps/oxagent-desktop-tauri");
  mkdirSync(path.join(app, "src"), { recursive: true });
  mkdirSync(path.join(root, "scripts"));
  const target = path.join(root, "scripts/prepare-release-resources.mjs");
  copyFileSync(script, target);
  writeFileSync(path.join(app, "package.json"), '{"version":"0.4.1090"}');
  writeFileSync(path.join(root, "LICENSE"), "license fixture");
  writeFileSync(path.join(root, "SOURCE.md"), "source instructions fixture\n");
  writeFileSync(path.join(app, "src/third-party-notices.txt"), "notices fixture");
  return {
    archiveReceipt(version, commit) {
      writeFileSync(path.join(root, "SOURCE.txt"), `OxAgent ${version}\nCommit: ${commit}\nsource instructions fixture\n`);
    },
    run: () => spawnSync(process.execPath, [target], { encoding: "utf8" }),
    resource: (name) => readFileSync(path.join(app, "src-tauri/resources", name), "utf8"),
  };
}

test("an extracted source archive stages resources without Git", (t) => {
  const f = fixture(t);
  f.archiveReceipt("0.4.1090", revision);
  const run = f.run();
  assert.equal(run.status, 0, run.stderr);
  assert.equal(f.resource("LICENSE"), "license fixture");
  assert.equal(f.resource("third-party-notices.txt"), "notices fixture");
  assert.match(f.resource("SOURCE.txt"), new RegExp(`Commit: ${revision} \\(source archive\\)`));
  assert.match(f.resource("SOURCE.txt"), /releases\/download\/v0\.4\.1090\/oxagent-source-0\.4\.1090\.tar\.gz/);
});

test("an archive receipt must match the manifest and name a full revision", (t) => {
  const f = fixture(t);
  for (const [version, commit] of [["0.4.1083", revision], ["0.4.1090", "not-a-revision"]]) {
    f.archiveReceipt(version, commit);
    const run = f.run();
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /Invalid source archive receipt/);
  }
});
