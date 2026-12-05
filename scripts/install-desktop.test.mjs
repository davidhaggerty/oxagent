import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./install.sh", import.meta.url));

test("Linux installs the amd64 Debian package rather than another format or a signature", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "oxagent-desktop-install-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const [name, stub] of Object.entries({
    uname: 'case "$1" in -s) echo Linux ;; -m) echo x86_64 ;; *) exit 1 ;; esac',
    id: 'echo 0',
    curl: `case "$1" in
  -fsSL) printf '%s\\n' '"tag_name": "v0.5.1"' '"browser_download_url": "https://example.invalid/OxAgent.AppImage"' '"browser_download_url": "https://example.invalid/OxAgent_amd64.deb.sig"' '"browser_download_url": "https://example.invalid/OxAgent_arm64.deb"' '"browser_download_url": "https://example.invalid/OxAgent_amd64.deb"' ;;
  -fSL) [ "$3" = https://example.invalid/OxAgent_amd64.deb ] && [ "$4" = -o ] && touch "$5" ;;
  *) exit 1 ;;
esac`,
    'apt-get': '[ "$1" = install ] && [ -f "$2" ] && printf "%s" "$2" > "$TEST_INSTALLED"',
  })) writeFileSync(path.join(dir, name), `#!/bin/sh\n${stub}\n`, { mode: 0o755 });
  const installed = path.join(dir, "installed");
  const run = spawnSync("sh", [script], {
    env: { ...process.env, PATH: `${dir}${path.delimiter}${process.env.PATH}`, TMPDIR: dir, TEST_INSTALLED: installed },
    encoding: "utf8",
  });
  assert.ifError(run.error);
  assert.equal(run.status, 0, run.stderr);
  assert.ok(existsSync(installed));
});
