import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const read = (name) => readFileSync(new URL(name, import.meta.url), "utf8");

test("landing directs desktop builders to the README's source quickstart", () => {
  const readme = read("../README.md");
  const landing = read("../docs/index.html");
  const desktop = landing.match(/<h3>Desktop App<\/h3>([\s\S]*?)<\/div>/)?.[1];
  assert.ok(desktop, "landing Desktop App box missing");
  assert.match(desktop, /href="https:\/\/github\.com\/[^/]+\/oxagent#get-started"/);
  assert.doesNotMatch(desktop, /<pre>|private repository/i);
  assert.match(readme, /^## Get started$/m);

  const quickstart = readme.split("### Install the desktop app from source\n")[1]?.split("\n### ")[0];
  assert.ok(quickstart);
  for (const platform of ["macOS", "Linux", "Windows"]) {
    const entry = quickstart.split(`**${platform} `)[1]?.split("\n\n\n")[0];
    assert.ok(entry, `README ${platform} instructions missing`);
    const [description, command] = entry.split("\n\n```bash\n");
    assert.match(command, /^git clone https:\/\/github\.com\/[^/]+\/oxagent\.git && cd oxagent && bash scripts\/install-from-source\.sh\n```/);
    if (platform !== "macOS") assert.match(description, /Unverified on an actual device/);
  }
});

test("source packaging stages a gateway that embeds the built frontend", () => {
  const script = read("./install-from-source.sh");
  assert.match(script, /npm ci\nnpm run web:build\ncd "\$repo_dir"\ncargo build --locked --release -p oxagent/);
  assert.match(script, /"\$gateway" config show[^\n]*\n\ncd "\$app_dir"\nOXAGENT_GATEWAY_BINARY="\$gateway" npm run build/);
  const overlay = JSON.parse(read("./source-install.tauri.json"));
  assert.equal(overlay.build.beforeBuildCommand, "npm run prepare:gateway");
  assert.equal(overlay.bundle.createUpdaterArtifacts, false);
});
