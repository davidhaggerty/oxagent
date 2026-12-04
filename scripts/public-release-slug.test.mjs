import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const read = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const slug = "davidhaggerty/oxagent";

const publicSurfaces = [
  "../README.md",
  "../Cargo.toml",
  "../SOURCE.md",
  "../docs/index.html",
  "../apps/oxagent-desktop-tauri/src/render/about.js",
  "../apps/oxagent-desktop-tauri/src-tauri/tauri.conf.json",
  "./prepare-release-resources.mjs",
];

test("public links, repository metadata, source offers and updater use the public mirror", () => {
  for (const file of publicSurfaces) {
    const links = [...read(file).matchAll(/https:\/\/github\.com\/([\w-]+\/oxagent)(?=\.git|[\s"'`/#<)]|$)/g)];
    assert.ok(links.length, `${file} is missing its public repository link`);
    for (const [, target] of links) assert.equal(target, slug, `${file} points at the wrong repository`);
  }
  const landing = read("../docs/index.html");
  assert.equal(`${landing.match(/const owner = '([^']+)'/)?.[1]}/${landing.match(/const repo = '([^']+)'/)?.[1]}`, slug);
});

test("desktop and CLI installers resolve assets on the public mirror", () => {
  for (const name of ["install", "install-cli"]) {
    assert.equal(read(`./${name}.sh`).match(/^REPO="([^"]+)"/m)?.[1], slug);
    assert.equal(read(`./${name}.ps1`).match(/^\$Repo\s*=\s*"([^"]+)"/m)?.[1], slug);
  }
});
