import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

export function newerVersion(candidate, current) {
  const parse = value => {
    if (!/^\d+\.\d+\.\d+$/.test(value)) throw new Error("Use a stable numeric version.");
    return value.split(".").map(Number);
  };
  const next = parse(candidate);
  const installed = parse(current);
  for (let index = 0; index < 3; index++) {
    if (next[index] !== installed[index]) return next[index] > installed[index];
  }
  return false;
}

export function updateServer({ bundle, signature, version, current, platform, port = 0 }) {
  if (!newerVersion(version, current)) throw new Error("The actual bundle version must exceed the installed version.");
  if (!signature.trim()) throw new Error("An updater signature is required.");
  if (!/^darwin-(aarch64|x86_64)$/.test(platform)) throw new Error("Unsupported macOS updater platform.");
  const bytes = readFileSync(bundle);
  const published = new Date().toISOString();
  const server = createServer((request, response) => {
    if (request.url === "/latest.json") {
      response.setHeader("Content-Type", "application/json");
      response.end(JSON.stringify({ version, notes: "Isolated local updater test.",
        pub_date: published, platforms: { [platform]: {
          signature: signature.trim(), url: `http://127.0.0.1:${server.address().port}/update.app.tar.gz`,
        } } }));
    } else if (request.url === "/update.app.tar.gz") {
      response.setHeader("Content-Length", bytes.length);
      response.end(bytes);
    } else {
      response.statusCode = 404;
      response.end();
    }
  });
  server.listen(port, "127.0.0.1");
  return server;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const bundle = process.env.BUNDLE;
  const current = process.env.CURRENT_VERSION;
  if (!bundle || !current) throw new Error("Set BUNDLE and CURRENT_VERSION for an isolated test app.");
  const entries = execFileSync("tar", ["-tzf", bundle], { encoding: "utf8" }).split("\n");
  const plist = entries.find(entry => /^[^/]+\.app\/Contents\/Info.plist$/.test(entry));
  if (!plist) throw new Error("Missing app Info.plist in updater archive.");
  const xml = execFileSync("tar", ["-xzOf", bundle, plist], { encoding: "utf8" });
  const version = xml.match(/<key>CFBundleShortVersionString<\/key>\s*<string>([^<]+)<\/string>/)?.[1];
  if (!version) throw new Error("Cannot read actual updater bundle version.");
  const server = updateServer({ bundle, signature: readFileSync(`${bundle}.sig`, "utf8"),
    version, current, platform: process.env.PLATFORM || "darwin-aarch64",
    port: Number(process.env.PORT || 8080) });
  server.on("listening", () => console.log(`Local updater: http://127.0.0.1:${server.address().port}/latest.json (${version})`));
  for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => server.close());
}
