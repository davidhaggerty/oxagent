#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync, readdirSync, statSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const app = path.join(root, "apps/oxagent-desktop-tauri");
const executable = process.env.CARGO_ABOUT_BIN || "cargo-about";
const toolVersion = execFileSync(executable, ["--version"], { encoding: "utf8" });
if (toolVersion.trim() !== "cargo-about 0.9.2") {
  throw new Error("Use cargo-about 0.9.2 to regenerate dependency notices.");
}

function harvest(manifest, output, workspace) {
  const args = ["generate", "--locked", "--fail", "--format", "json",
    "-c", path.join(root, "about.toml"), "-m", manifest, "-o", output];
  if (workspace) args.push("--workspace");
  execFileSync(executable, args, { cwd: root, stdio: "inherit" });
  return JSON.parse(readFileSync(output, "utf8"));
}

function renderLicenses(reports) {
  const sections = new Map();
  for (const report of reports) {
    for (const license of report.licenses) {
      if (!license.source_path && ["MIT", "BSD-3-Clause"].includes(license.id)) continue;
      const dependencies = license.used_by.filter(({ crate }) => crate.source);
      if (!dependencies.length) continue;
      if (!license.text.trim()) throw new Error(`Missing ${license.id} license text`);
      const key = `${license.id}\n${license.text.trim()}`;
      const section = sections.get(key) || { license, crates: new Map() };
      for (const { crate } of dependencies) {
        section.crates.set(`${crate.name} ${crate.version}`, crate.repository || "");
      }
      sections.set(key, section);
    }
  }
  return [...sections.entries()].sort(([left], [right]) => left.localeCompare(right))
    .map(([, { license, crates }]) => {
      const names = [...crates.entries()].sort(([left], [right]) => left.localeCompare(right))
        .map(([name, repository]) => `${name}${repository ? ` — ${repository}` : ""}`);
      return `\nRust dependencies — ${license.id}\n${names.join("\n")}\n\n${license.text.trim()}\n`;
    }).join("\n");
}

function originalNotices(name, dependency, overrides) {
  const directory = path.dirname(dependency.manifest_path);
  const files = readdirSync(directory).filter(file =>
    /(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE)/i.test(file) &&
    statSync(path.join(directory, file)).isFile());
  const originals = files.map(file => ({
    text: readFileSync(path.join(directory, file), "utf8"),
    url: dependency.repository || "https://crates.io",
  }));
  if (!files.length && dependency.license !== "MPL-2.0") {
    const override = overrides[name];
    if (!override) throw new Error(`Original license notice requires review: ${name}`);
    for (const file of override.files) {
      const text = readFileSync(path.join(root, file.path), "utf8");
      if (createHash("sha256").update(text).digest("hex") !== file.sha256) {
        throw new Error(`Upstream license checksum changed: ${file.path}`);
      }
      originals.push({ text, url: file.url });
    }
  }
  return originals;
}

function renderOriginalNotices(reports) {
  const overrides = JSON.parse(readFileSync(path.join(root, "licenses/overrides.json")));
  const dependencies = new Map(reports.flatMap(report => report.crates)
    .filter(({ package: dependency }) => dependency.source)
    .map(({ package: dependency }) => [`${dependency.name}@${dependency.version}`, dependency]));
  const notices = new Map();
  for (const [name, dependency] of dependencies) {
    const originals = originalNotices(name, dependency, overrides);
    for (const original of originals) {
      const key = original.text.trim();
      const notice = notices.get(key) || { text: key, names: new Set(), urls: new Set() };
      notice.names.add(name);
      notice.urls.add(original.url);
      notices.set(key, notice);
    }
  }
  return [...notices.values()].sort((left, right) => left.text.localeCompare(right.text))
    .map(notice => `Original dependency notices\n${[...notice.names].sort().join("\n")}\n` +
      `${[...notice.urls].sort().join("\n")}\n\n${notice.text}\n`).join("\n");
}

const temporary = mkdtempSync(path.join(tmpdir(), "oxagent-notices-"));
try {
  const reports = [
    harvest(path.join(root, "Cargo.toml"), path.join(temporary, "workspace.json"), true),
    harvest(path.join(app, "src-tauri/Cargo.toml"), path.join(temporary, "desktop.json"), false),
  ];
  const frontend = readFileSync(path.join(app, "src/frontend-notices.txt"), "utf8");
  // Every showcase scaffold's vendor files come from this one shared copy; a
  // per-showcase tree would let each fixture ship its own revision.
  const fixtureVendor = path.join(root, "fixtures/vendor/three-r187");
  const rule = "─".repeat(72);
  const fixtureNotices = [
    ["Three.js r187 — https://github.com/mrdoob/three.js", "LICENSE-three.txt"],
    ["Earcut v2.2.4 — https://github.com/mapbox/earcut (ported in Three.js)", "LICENSE-earcut.txt"],
  ].map(([title, file]) => `${rule}\n${title}\n${rule}\n${readFileSync(path.join(fixtureVendor, file), "utf8").trim()}`)
    .join("\n\n");
  const text = `${frontend.trim()}\n\n${fixtureNotices}\n\nRust dependency notices\n` +
    "Generated by scripts/generate-notices.mjs with cargo-about 0.9.2.\n" +
    "Includes transitive and build dependencies across all release targets; excludes dev-only dependencies.\n" +
    renderLicenses(reports) + "\n" + renderOriginalNotices(reports);
  const normalized = text.replace(/<<[^>]*>>/g, "").split(/\r?\n/)
    .map(line => line.trimEnd()).join("\n");
  const output = path.join(app, "src/third-party-notices.txt");
  if (process.argv.includes("--check")) {
    if (readFileSync(output, "utf8") !== normalized) throw new Error("Dependency notices are stale.");
    if (readFileSync(path.join(app, "src/license.txt"), "utf8") !== readFileSync(path.join(root, "LICENSE"), "utf8")) {
      throw new Error("Bundled project license is stale.");
    }
  } else {
    writeFileSync(output, normalized);
    writeFileSync(path.join(app, "src/license.txt"), readFileSync(path.join(root, "LICENSE")));
  }
  const dependencies = new Set(reports.flatMap(report => report.crates)
    .filter(({ package: dependency }) => dependency.source)
    .map(({ package: dependency }) => `${dependency.name} ${dependency.version}`));
  console.log(`Dependency notices verified: ${dependencies.size} Rust package versions.`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
