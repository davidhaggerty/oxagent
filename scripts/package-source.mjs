#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import {
  cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync, rmSync, existsSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const output = path.resolve(process.argv[2] || "");
const revision = process.argv[3];
if (!process.argv[2] || !revision) {
  throw new Error("Usage: node scripts/package-source.mjs OUTPUT REVISION");
}
const commit = execFileSync("git", ["rev-parse", `${revision}^{commit}`],
  { cwd: root, encoding: "utf8" }).trim();

function vendorRust(source) {
  const config = execFileSync("cargo", ["vendor", "--locked", "--versioned-dirs",
    "--sync", "apps/oxagent-desktop-tauri/src-tauri/Cargo.toml", "vendor/rust"],
  { cwd: source, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  mkdirSync(path.join(source, ".cargo"), { recursive: true });
  const configPath = path.join(source, ".cargo/config.toml");
  const original = existsSync(configPath) ? readFileSync(configPath, "utf8") : "";
  writeFileSync(configPath, `${original}\n${config}`);
}

function vendorFrontend(source) {
  const app = path.join(source, "apps/oxagent-desktop-tauri");
  const manifest = JSON.parse(readFileSync(path.join(app, "package.json"), "utf8"));
  const lock = JSON.parse(readFileSync(path.join(app, "package-lock.json"), "utf8"));
  const pending = Object.keys(manifest.dependencies).filter(name => name !== "vite");
  const copied = new Set();
  while (pending.length) {
    const name = pending.pop();
    if (copied.has(name)) continue;
    const dependency = lock.packages[`node_modules/${name}`];
    if (!dependency) throw new Error(`Missing locked frontend dependency: ${name}`);
    const installed = path.join(root, "apps/oxagent-desktop-tauri/node_modules", name);
    const installedManifest = JSON.parse(
      readFileSync(path.join(installed, "package.json"), "utf8"));
    if (installedManifest.version !== dependency.version) {
      throw new Error(`Stale frontend dependency: ${name}`);
    }
    cpSync(installed, path.join(source, "vendor/npm", name), { recursive: true });
    copied.add(name);
    pending.push(...Object.keys(dependency.dependencies || {}));
  }
}

const temporary = mkdtempSync(path.join(tmpdir(), "oxagent-source-"));
try {
  const archive = path.join(temporary, "tracked.tar");
  const source = path.join(temporary, "source");
  mkdirSync(source);
  execFileSync("git", ["archive", "--format=tar", commit, "-o", archive], { cwd: root });
  execFileSync("tar", ["-xf", archive, "-C", source]);
  const app = path.join(source, "apps/oxagent-desktop-tauri");
  const { version } = JSON.parse(readFileSync(path.join(app, "package.json"), "utf8"));
  vendorRust(source);
  vendorFrontend(source);
  writeFileSync(path.join(source, "SOURCE.txt"), `OxAgent ${version}\nCommit: ${commit}\n` +
    readFileSync(path.join(source, "SOURCE.md"), "utf8"));
  mkdirSync(output, { recursive: true });
  const destination = path.join(output, `oxagent-source-${version}.tar.gz`);
  execFileSync("tar", ["-czf", destination, "-C", source, "."]);
  console.log(destination);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
