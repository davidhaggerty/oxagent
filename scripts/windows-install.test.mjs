import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdtempSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const scripts = fileURLToPath(new URL(".", import.meta.url));
function scratch(t) {
  const dir = mkdtempSync(join(tmpdir(), "Windows installer "));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

for (const scenario of ["success", "missing", "failed"]) {
  test(`Windows release installer: ${scenario}`, t => {
    const dir = scratch(t);
    const run = spawnSync("pwsh", ["-NoProfile", "-NonInteractive", "-Command", `
      $ErrorActionPreference = 'Stop'
      function Invoke-RestMethod {
        $names = @('OxAgent_0.5.2_x64-setup.exe.sig', 'OxAgent_0.5.2_arm64-setup.exe', 'old.msi')
        if ($env:SCENARIO -ne 'missing') { $names += 'OxAgent_0.5.2_x64-setup.exe' }
        @{ tag_name = 'v0.5.2'; assets = @($names | ForEach-Object {
          @{ name = $_; browser_download_url = "https://example.invalid/$_" }
        }) }
      }
      function Invoke-WebRequest($Uri, $OutFile, [switch]$UseBasicParsing) {
        if ($Uri -ne 'https://example.invalid/OxAgent_0.5.2_x64-setup.exe') { throw 'wrong asset' }
        Set-Content -LiteralPath $OutFile -Value 'stub'
      }
      function Start-Process($FilePath, $ArgumentList, [switch]$Wait, [switch]$PassThru) {
        if (!(Test-Path -LiteralPath $FilePath) -or $ArgumentList -ne '/S' -or !$Wait -or !$PassThru) { throw 'wrong launch' }
        Write-Host 'ran NSIS'
        @{ ExitCode = if ($env:SCENARIO -eq 'failed') { 7 } else { 0 } }
      }
      & ./install.ps1
    `], { cwd: scripts, encoding: "utf8", env: { ...process.env, TEMP: dir, SCENARIO: scenario } });
    if (run.error?.code === "ENOENT" && process.platform !== "win32") return t.skip("pwsh unavailable");
    assert.ifError(run.error);
    if (scenario === "success") {
      assert.equal(run.status, 0, run.stderr);
      assert.match(run.stdout, /Installed successfully/);
    } else {
      assert.notEqual(run.status, 0);
      assert.match(run.stderr.replace(/\x1b\[[0-9;]*m/g, "").split("\n").filter(line => !line.includes("throw ")).join("\n"), scenario === "failed" ? /exit code 7/ : /x64-setup\.exe/);
    }
    assert.deepEqual(readdirSync(dir), []);
  });
}

test("Git Bash uses the requested short Cargo root and reports the generated NSIS file", t => {
  const root = scratch(t);
  mkdirSync(join(root, "scripts"));
  mkdirSync(join(root, "apps/oxagent-desktop-tauri"), { recursive: true });
  copyFileSync(join(scripts, "install-from-source.sh"), join(root, "scripts/install-from-source.sh"));
  copyFileSync(join(scripts, "../apps/oxagent-desktop-tauri/package.json"), join(root, "apps/oxagent-desktop-tauri/package.json"));
  const run = spawnSync("bash", ["-c", `
    uname() { echo MINGW64_NT; }
    cygpath() { echo "$2"; }
    export CARGO_TARGET_DIR="$PWD/short build"
    cargo() {
      mkdir -p "$CARGO_TARGET_DIR/release"
      printf '#!/bin/sh\\nexit 0\\n' > "$CARGO_TARGET_DIR/release/oxagent.exe"
      chmod +x "$CARGO_TARGET_DIR/release/oxagent.exe"
    }
    npm() {
      if [[ "$1" == run && "$2" == build ]]; then
        [[ "$*" == *'--bundles nsis '* && -f "$OXAGENT_GATEWAY_BINARY" ]] || exit 2
        mkdir -p "$CARGO_TARGET_DIR/release/bundle/nsis"
        echo stub > "$CARGO_TARGET_DIR/release/bundle/nsis/OxAgent_$(node -p 'require("./package.json").version')_x64-setup.exe"
      fi
    }
    source scripts/install-from-source.sh
  `], { cwd: root, encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /short build\/release\/bundle\/nsis\/OxAgent_[\d.]+_x64-setup\.exe/);
});
