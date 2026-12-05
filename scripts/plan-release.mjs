#!/usr/bin/env node
// Decide whether a publish builds a release, and which tag it carries.
//
// The public mirror is published by one digest push to `main`, so the version in
// `apps/oxagent-desktop-tauri/package.json` is the whole input: the tag always
// follows that number (docs/releasing.md), a version whose release is already
// published is spent, and a digest that does not bump the number must not build
// again. The workflow creates the tag from the same decision, so the tag, the
// archives, and the source offer never disagree.
import { readFileSync, appendFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

/// The tag a version carries, spelled once.
export function tagForVersion(version) {
  return `v${version}`;
}

/// Whether this run builds, from the version plus the tag's release state:
/// `none` (no release object yet), `draft` (a build to finish or replace), or
/// `published` (the number is spent). `force` is the deliberate rebuild an
/// operator asks for by hand.
export function resolveRelease({ version, requestedTag = "", release = "none", force = false }) {
  const tag = tagForVersion(version);
  if (requestedTag && requestedTag !== tag) {
    throw new Error(
      `Requested tag ${requestedTag} does not match package.json version ${version} (${tag}).`,
    );
  }
  if (release === "published" && !force) {
    return {
      tag,
      shouldBuild: false,
      reason: `${tag} is already published; run scripts/bump-version.sh before the next publish.`,
    };
  }
  if (release === "draft") {
    return { tag, shouldBuild: true, reason: `finishing the draft release for ${tag}.` };
  }
  return { tag, shouldBuild: true, reason: `building ${tag}.` };
}

/// The desktop matrix. macOS carries the signing and notarization gate, so it
/// is the one entry a credentials-free release drops: a bundle Gatekeeper
/// refuses is worse than no bundle, and the Linux and Windows shells plus the
/// CLI archives still ship. `onlyMacos` is the rehearsal switch: the signing
/// gate is the part a private run is worth spending metered minutes on, and the
/// mirror builds every platform for free on the same tag.
export function desktopTargets({ macos = true, onlyMacos = false } = {}) {
  if (onlyMacos) {
    return macos ? [{ platform: "macos-15", target: "aarch64-apple-darwin" }] : [];
  }
  const targets = [
    { platform: "ubuntu-latest", target: "x86_64-unknown-linux-gnu" },
    { platform: "windows-latest", target: "x86_64-pc-windows-msvc" },
  ];
  if (macos) targets.unshift({ platform: "macos-15", target: "aarch64-apple-darwin" });
  return targets;
}

/// Whether this release carries the macOS bundle. The publish path takes no
/// inputs, so the credentials decide: an unattended publish ships the rest of
/// the artifacts instead of failing on a certificate that was never installed.
/// An operator can also drop the bundle deliberately.
export function macosBundle({ skipMacos = false, appleCredentials = false } = {}) {
  return appleCredentials && !skipMacos;
}

/// Whether this run publishes the standalone CLI archives. A private rehearsal
/// that is only after the desktop bundles skips them: the four CLI jobs — two of
/// them on macOS at the 10x runner rate — carry no bundle gate to rehearse.
export function shipsCli({ onlyMacos = false, desktopOnly = false } = {}) {
  return !onlyMacos && !desktopOnly;
}

/// The release state for a tag. A 404 is "no release object yet", which is the
/// ordinary first-build case rather than an error.
export async function releaseState({ tag, repository, token, fetchImpl = fetch }) {
  const response = await fetchImpl(`https://api.github.com/repos/${repository}/releases/tags/${tag}`, {
    headers: {
      authorization: `Bearer ${token}`,
      accept: "application/vnd.github+json",
      "x-github-api-version": "2022-11-28",
    },
  });
  if (response.status === 404) return "none";
  if (!response.ok) {
    throw new Error(`Release lookup failed for ${tag}: ${response.status} ${await response.text()}`);
  }
  const body = await response.json();
  return body.draft ? "draft" : "published";
}

async function main() {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const manifest = JSON.parse(
    readFileSync(path.join(root, "apps/oxagent-desktop-tauri/package.json"), "utf8"),
  );
  const requestedTag = (process.env.REQUESTED_TAG ?? "").trim();
  const force = (process.env.FORCE_REBUILD ?? "").toLowerCase() === "true";
  const macos = macosBundle({
    skipMacos: (process.env.SKIP_MACOS ?? "").toLowerCase() === "true",
    appleCredentials: (process.env.APPLE_CREDENTIALS ?? "").toLowerCase() === "true",
  });
  const onlyMacos = (process.env.ONLY_MACOS ?? "").toLowerCase() === "true";
  const desktopOnly = (process.env.DESKTOP_ONLY ?? "").toLowerCase() === "true";
  const desktopMatrix = desktopTargets({ macos, onlyMacos });
  const cli = shipsCli({ onlyMacos, desktopOnly });
  const repository = process.env.GITHUB_REPOSITORY;
  const token = process.env.GITHUB_TOKEN;
  if (!repository || !token) throw new Error("GITHUB_REPOSITORY and GITHUB_TOKEN are required.");

  const probeTag = requestedTag || tagForVersion(manifest.version);
  const release = await releaseState({ tag: probeTag, repository, token });
  const planned = resolveRelease({ version: manifest.version, requestedTag, release, force });
  // A macOS-only run with no Apple credentials has nothing to build, and
  // building nothing must not create the tag either.
  const decision = onlyMacos && !macos
    ? {
        tag: planned.tag,
        shouldBuild: false,
        reason: `${planned.tag}: a macOS-only run needs Apple signing credentials; nothing to build.`,
      }
    : planned;

  console.log(`${decision.tag}: ${decision.reason}`);
  if (!macos) {
    console.log("macOS desktop bundle skipped: this release has no Apple signing credentials.");
  }
  if (onlyMacos) {
    console.log(`macOS-only run: ${desktopMatrix.length} desktop target(s), CLI archives skipped.`);
  }
  const output = process.env.GITHUB_OUTPUT;
  if (output) {
    appendFileSync(
      output,
      `tag=${decision.tag}\nshould_build=${decision.shouldBuild}\nreason=${decision.reason}\n` +
        `macos=${macos}\ncli=${cli}\n` +
        `desktop_matrix=${JSON.stringify(desktopMatrix)}\n`,
    );
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  await main();
}
