import { test } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { newerVersion, updateServer } from "./update-server.mjs";

test("rejects equal/older or invalid bundle versions", () => {
  assert.equal(newerVersion("0.4.172", "0.4.171"), true);
  assert.equal(newerVersion("0.2.99", "0.4.171"), false);
  assert.equal(newerVersion("0.4.171", "0.4.171"), false);
  assert.throws(() => newerVersion("fake", "0.4.171"));
});

test("serves a matching manifest and bytes on loopback only", async () => {
  const directory = mkdtempSync(path.join(tmpdir(), "oxagent-update-server-"));
  const bundle = path.join(directory, "test.app.tar.gz");
  writeFileSync(bundle, "test archive bytes");
  const server = updateServer({ bundle, signature: "test signature",
    version: "0.4.172", current: "0.4.171", platform: "darwin-aarch64" });
  try {
    await once(server, "listening");
    assert.equal(server.address().address, "127.0.0.1");
    const base = `http://127.0.0.1:${server.address().port}`;
    const manifest = await (await fetch(`${base}/latest.json`)).json();
    const artifact = manifest.platforms["darwin-aarch64"];
    assert.equal(manifest.version, "0.4.172");
    assert.equal(artifact.signature, "test signature");
    assert.equal(await (await fetch(artifact.url)).text(), "test archive bytes");
    assert.equal((await fetch(`${base}/anything-else`)).status, 404);
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    rmSync(directory, { recursive: true, force: true });
  }
});
