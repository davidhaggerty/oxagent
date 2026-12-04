#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync, appendFileSync, rmSync } from "node:fs";
import { randomBytes } from "node:crypto";
import path from "node:path";

const runnerTemporary = process.env.RUNNER_TEMP;
if (!runnerTemporary || !process.env.GITHUB_ENV) throw new Error("Certificate import runs in the isolated release job.");
for (const name of ["APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGNING_IDENTITY"]) {
  if (!process.env[name]) throw new Error(`Missing signing credential: ${name}`);
}
if (!process.env.APPLE_SIGNING_IDENTITY.startsWith("Developer ID Application:")) {
  throw new Error("Developer ID Application identity required.");
}
const directory = mkdtempSync(path.join(runnerTemporary, "oxagent-signing-"));
const keychain = path.join(directory, "release.keychain-db");
const certificate = path.join(directory, "certificate.p12");
const password = randomBytes(24).toString("hex");
const security = args => {
  try {
    return execFileSync("security", args, { encoding: "utf8", stdio: "pipe" });
  } catch {
    throw new Error(`macOS signing operation failed: ${args[0]}`);
  }
};
try {
  writeFileSync(certificate, Buffer.from(process.env.APPLE_CERTIFICATE, "base64"), { mode: 0o600 });
  security(["create-keychain", "-p", password, keychain]);
  security(["unlock-keychain", "-p", password, keychain]);
  security(["set-keychain-settings", "-t", "3600", "-u", keychain]);
  security(["import", certificate, "-k", keychain, "-P", process.env.APPLE_CERTIFICATE_PASSWORD, "-T", "/usr/bin/codesign"]);
  security(["set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", password, keychain]);
  const previous = [...security(["list-keychains", "-d", "user"]).matchAll(/"([^"]+)"/g)]
    .map(match => match[1]);
  security(["list-keychains", "-d", "user", "-s", keychain, ...previous]);
  const identities = security(["find-identity", "-v", "-p", "codesigning", keychain]);
  if (!identities.includes(`"${process.env.APPLE_SIGNING_IDENTITY}"`)) throw new Error("Requested signing identity was not imported.");
  appendFileSync(process.env.GITHUB_ENV, `OXAGENT_SIGNING_KEYCHAIN=${keychain}\n`);
  console.log("Developer ID certificate imported into an isolated release keychain.");
} catch (error) {
  try { security(["delete-keychain", keychain]); } catch { /* import may not have created it */ }
  rmSync(directory, { recursive: true, force: true });
  throw error;
} finally {
  rmSync(certificate, { force: true });
}
