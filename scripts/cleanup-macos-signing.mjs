import { execFileSync } from "node:child_process";
import { rmSync } from "node:fs";
import path from "node:path";

const keychain = process.env.OXAGENT_SIGNING_KEYCHAIN;
if (keychain) {
  const directory = path.dirname(keychain);
  if (!process.env.RUNNER_TEMP || path.dirname(directory) !== path.resolve(process.env.RUNNER_TEMP) ||
      !path.basename(directory).startsWith("oxagent-signing-")) throw new Error("Unexpected release keychain path.");
  execFileSync("security", ["delete-keychain", keychain]);
  rmSync(directory, { recursive: true, force: true });
}
