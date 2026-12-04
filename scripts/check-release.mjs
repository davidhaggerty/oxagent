#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export function missingSigningInputs(platform, environment) {
  const required = ["TAURI_SIGNING_PRIVATE_KEY"];
  if (platform === "macOS") required.push("APPLE_CERTIFICATE",
    "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGNING_IDENTITY",
    "APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID");
  const missing = required.filter(name => !environment[name]);
  if (platform === "macOS" && environment.APPLE_SIGNING_IDENTITY &&
      !environment.APPLE_SIGNING_IDENTITY.startsWith("Developer ID Application:")) {
    missing.push("APPLE_SIGNING_IDENTITY must be Developer ID Application");
  }
  return missing;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const manifest = JSON.parse(readFileSync(path.join(root, "apps/oxagent-desktop-tauri/package.json")));
  const tag = process.argv[2];
  if (tag !== `v${manifest.version}`) throw new Error(`Release tag must be v${manifest.version}`);
  const git = args => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
  if (git(["rev-parse", `${tag}^{commit}`]) !== git(["rev-parse", "HEAD"])) {
    throw new Error("Release checkout does not match the requested tag.");
  }
  if (git(["diff", "HEAD", "--name-only"])) throw new Error("Release checkout has tracked modifications.");
  const missing = process.argv.includes("--tag-only") ? []
    : missingSigningInputs(process.env.RUNNER_OS, process.env);
  if (missing.length) throw new Error(`Missing release credentials: ${missing.join(", ")}`);
  console.log(`Release preflight passed: ${tag}`);
}
