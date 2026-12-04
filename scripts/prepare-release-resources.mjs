#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const app = path.join(root, "apps/oxagent-desktop-tauri");
const resources = path.join(app, "src-tauri/resources");
const { version } = JSON.parse(readFileSync(path.join(app, "package.json"), "utf8"));
function sourceRevision() {
  const git = (args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
  if (existsSync(path.join(root, ".git"))) {
    return git(["rev-parse", "HEAD"]) + (git(["diff", "HEAD", "--name-only"]) ? " (local modifications)" : "");
  }
  const receipt = path.join(root, "SOURCE.txt");
  if (!existsSync(receipt)) throw new Error("Build from a Git checkout or an OxAgent corresponding-source archive.");
  const [release, revision] = readFileSync(receipt, "utf8").split(/\r?\n/, 2);
  const match = /^Commit: ([a-f0-9]{40}|[a-f0-9]{64})$/.exec(revision);
  if (release !== `OxAgent ${version}` || !match) throw new Error("Invalid source archive receipt.");
  return `${match[1]} (source archive)`;
}
const revision = sourceRevision();
const commit = revision.split(" ", 1)[0];
mkdirSync(resources, { recursive: true });
copyFileSync(path.join(root, "LICENSE"), path.join(resources, "LICENSE"));
copyFileSync(path.join(app, "src/third-party-notices.txt"), path.join(resources, "third-party-notices.txt"));
const sourceUrl = `https://github.com/davidhaggerty/oxagent/releases/download/v${version}/oxagent-source-${version}.tar.gz`;
const source = `OxAgent ${version}\nCommit: ${revision}\n` +
  `Source archive: ${sourceUrl}\nSource tree: https://github.com/davidhaggerty/oxagent/tree/${commit}\n\n` +
  readFileSync(path.join(root, "SOURCE.md"), "utf8");
writeFileSync(path.join(resources, "SOURCE.txt"), source);
