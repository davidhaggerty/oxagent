import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

function fixture(includeNotices) {
  const directory = mkdtempSync(path.join(tmpdir(), "oxagent-installer-"));
  const staging = path.join(directory, "stage");
  const tools = path.join(directory, "tools");
  mkdirSync(staging);
  mkdirSync(tools);
  writeFileSync(path.join(staging, "oxagent"), "#!/bin/sh\necho test-binary\n", { mode: 0o755 });
  if (includeNotices) for (const name of ["LICENSE", "SOURCE.txt", "third-party-notices.txt"]) {
    writeFileSync(path.join(staging, name), `test ${name}`);
  }
  const archive = path.join(directory, "archive.tar.gz");
  execFileSync("tar", ["-czf", archive, "-C", staging, "."]);
  const urls = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu"]
    .map(target => ({ browser_download_url: `https://example.invalid/oxagent-${target}.tar.gz` }));
  const release = path.join(directory, "release.json");
  writeFileSync(release, JSON.stringify({ tag_name: "v0.4.172", assets: urls }));
  writeFileSync(path.join(tools, "curl"),
    '#!/bin/sh\ncase "$*" in\n*api.github.com*) cat "$TEST_RELEASE" ;;\n*) while [ "$1" != "-o" ]; do shift; done; cp "$TEST_ARCHIVE" "$2" ;;\nesac\n',
    { mode: 0o755 });
  return { directory, install: path.join(directory, "install"), environment: {
    ...process.env, PATH: `${tools}:${process.env.PATH}`, TEST_RELEASE: release,
    TEST_ARCHIVE: archive, INSTALL_DIR: path.join(directory, "install"),
  } };
}

test("installer retains license notices and corresponding-source instructions", () => {
  const setup = fixture(true);
  try {
    execFileSync("sh", ["scripts/install-cli.sh"], { env: setup.environment });
    for (const name of ["LICENSE", "SOURCE.txt", "third-party-notices.txt"]) {
      assert.equal(readFileSync(path.join(setup.install, "oxagent-licenses", name), "utf8"), `test ${name}`);
    }
    assert.equal(execFileSync(path.join(setup.install, "oxagent"), { encoding: "utf8" }).trim(), "test-binary");
  } finally { rmSync(setup.directory, { recursive: true, force: true }); }
});

test("installer rejects a release archive without license/source notices", () => {
  const setup = fixture(false);
  try {
    assert.throws(() => execFileSync("sh", ["scripts/install-cli.sh"], { env: setup.environment }));
  } finally { rmSync(setup.directory, { recursive: true, force: true }); }
});
