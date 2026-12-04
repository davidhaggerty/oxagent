import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// Sample-default truth guard: the schema default is
// `[gateway.runtime] benchmark_default_samples: 1` (crates/config/src/schema.rs).
// Public copy and compiled help must not claim another default.

function read(path) {
  return readFileSync(new URL(path, import.meta.url), "utf8");
}

test("landing page states the one-sample default, not five", () => {
  const landing = read("../docs/index.html");
  assert.ok(!/five samples/i.test(landing), "landing still claims five samples");
  assert.match(landing, /one sample per task\/model cell by default/i,
    "landing lacks the one-sample default statement");
});

test("CLI guide does not contradict itself about the default", () => {
  const guide = read("../docs/cli.md").replace(/\s+/g, " ");
  assert.ok(!/default 3 samples/i.test(guide), "guide still claims a default of 3");
  assert.match(guide, /one sample per task by default/i,
    "guide lacks the one-sample default statement");
});

test("compiled help text carries no hardcoded sample count", () => {
  const source = read("../crates/cli/src/benchmark.rs");
  assert.ok(!/samples-3/.test(source), "help text still hardcodes the 3-sample standard");
  assert.match(source, /benchmark_default_samples/, "help text should reference the configured default");
});

test("temperature help states the provider-profile default, not greedy-by-default", () => {
  const source = read("../crates/cli/src/benchmark.rs");
  assert.ok(!/benchmark default is greedy/i.test(source),
    "temperature help still claims greedy-by-default (provider profiles default to 1.0)");
  assert.match(source, /provider profile's temperature/i,
    "temperature help should reference the provider profile default");
});

test("CLI guide explains first-run outcomes without a provider", () => {
  const guide = read("../docs/cli.md").replace(/\s+/g, " ");
  // A fresh profile stores no definition: `benchmark run <id>` bails with
  // "Benchmark '<id>' not found" until `benchmark create` saves one
  // (crates/cli/src/benchmark.rs), so the guide must show that step rather
  // than promise built-in suites provision themselves.
  assert.match(guide, /needs a stored definition/,
    "guide should state that a run needs a stored definition");
  assert.match(guide, /benchmark create --template/,
    "guide should show the create step before running a suite by name");
  assert.ok(!/provision on their first run/.test(guide),
    "guide must not claim built-in templates provision on first run");
  assert.match(guide, /every cell failing a provider error/,
    "guide should describe the provider-less first-run outcome");
  assert.match(guide, /oxagent doctor/, "guide should point at doctor for diagnosis");
});

test("the documented Node floor matches the desktop package engines field", () => {
  const readme = read("../README.md");
  const pkg = JSON.parse(readFileSync(new URL("../apps/oxagent-desktop-tauri/package.json", import.meta.url), "utf8"));
  const m = readme.match(/Node\.js ([\d.]+)\+/);
  assert.ok(m, "README Node floor missing");
  assert.equal(`>=${m[1]}`, pkg.engines?.node, "engines floor differs from the documented Node requirement");
  const quickstart = read("../docs/index.html").match(/<section class="quickstart card">([\s\S]*?)<\/section>/)?.[1];
  assert.ok(quickstart, "landing quickstart section missing");
  assert.match(
    quickstart,
    new RegExp(`Node\\.js ${m[1].replace(".", "\\.")}\\+`),
    "landing quick start should state the same Node floor the README documents",
  );
});

test("the documented Rust floor matches the toolchain and the landing", () => {
  const readme = read("../README.md");
  const cargo = read("../Cargo.toml");
  const quickstart = read("../docs/index.html").match(/<section class="quickstart card">([\s\S]*?)<\/section>/)?.[1];
  const doc = readme.match(/Rust ([\d.]+)\+/);
  const toolchain = cargo.match(/rust-version = "([\d.]+)"/);
  assert.ok(doc, "README Rust floor missing");
  assert.equal(doc[1], toolchain?.[1], "Cargo.toml rust-version differs from the documented Rust requirement");
  assert.ok(quickstart, "landing quickstart section missing");
  assert.match(
    quickstart,
    new RegExp(`Rust ${doc[1].replace(".", "\\.")}\\+`),
    "landing quick start should state the same Rust floor the README documents",
  );
});

test("token-usage claims match the traced scorecard behavior", () => {
  // The scorecard reports per-cell tokens: a Tokens column in the markdown
  // table (per-task total) plus a header breakdown. Keep the docs honest
  // about that shape; the renderer lives in crates/benchmarks/src/scoring.rs.
  const scoring = read("../crates/benchmarks/src/scoring.rs");
  assert.match(scoring, /\| Target \| Task \| Allowed tools \| Selected \| Score \| Status \| Category \| Tokens \| Receipt \| Failure \|/,
    "scorecard table lost the Tokens column");
  assert.match(scoring, /Tokens: \{\} total \(\{\} prompt \+ \{\} completion\)/,
    "scorecard header lost the prompt/completion token breakdown");
  assert.match(scoring, /Tokens to solve: mean \{\} over \{passed_cells\} passed cell/,
    "scorecard header lost the tokens-to-solve line");
  assert.match(scoring, /Cost: \$\{p:\.4\} priced floor/,
    "scorecard cost line lost the priced-floor wording");
  // Contention moves wall-clock metrics without moving token counts: the
  // help text and the runtime contracts doc must keep stating the same
  // comparability caveat (crates/cli/src/benchmark.rs, docs/runtime-contracts.md).
  const help = read("../crates/cli/src/benchmark.rs").replace(/\/\/\//g, " ").replace(/\s+/g, " ");
  assert.match(help, /duration and tokens\/sec are not comparable across runs at different widths/,
    "help text lost the tokens/sec comparability caveat");
  const contracts = read("../docs/runtime-contracts.md").replace(/\s+/g, " ");
  assert.match(contracts, /duration and tokens\/sec are not comparable across runs at different fan-out/,
    "runtime contracts lost the tokens/sec comparability caveat");
  assert.match(contracts, /metadata\.cell_concurrency/,
    "runtime contracts lost the stamped-concurrency pointer");
  // The CLI guide keeps teaching the scorecard command without inventing
  // token-column details beyond what the renderer prints.
  const guide = read("../docs/cli.md").replace(/\s+/g, " ");
  assert.match(guide, /benchmark scorecard <run-id> --format markdown/,
    "guide lost the scorecard command example");
});

test("doctor claims match the traced gate behavior", () => {
  // Executed `oxagent doctor` against an isolated profile in four
  // config states (defaults / fresh memory path / malformed agents / empty
  // agents). The guide's promise — doctor diagnoses setup — held in every
  // reachable state; pin the wording of both sides so it stays true.
  const guide = read("../docs/cli.md").replace(/\s+/g, " ");
  assert.match(guide, /`oxagent doctor` diagnoses setup/,
    "guide lost the doctor pointer beside the provider-less first run");
  assert.match(guide, /If setup fails, run `oxagent doctor`/,
    "guide lost the setup-failure doctor pointer");
  const main = read("../crates/cli/src/main.rs");
  assert.match(main, /doctor: one or more checks failed/,
    "doctor lost its non-zero health-gate exit path (CI and scripts act on it)");
  assert.match(main, /No provider profiles configured under multi_agent\.agents/,
    "doctor lost the missing-provider finding wording");
  assert.match(main, /Some checks failed — see above/,
    "doctor lost the failure summary line");
  const validate = read("../crates/config/src/validate.rs");
  assert.match(validate, /multi_agent\.agents must define at least one provider profile/,
    "config validation lost the empty-agents rejection (the reachable state for a provider-less config)");
});

test("CLI-only surfaces never gain an npm or node step", () => {
  // /28 scope Node to the desktop frontend build; the CLI install
  // Path and the landing's CLI box must stay Rust-only (enumeration:
  // both installers are curl/tar/mv/chmod, the CLI box is cargo-only).
  const sh = read("../scripts/install-cli.sh");
  const ps1 = read("../scripts/install-cli.ps1");
  for (const [name, source] of [["install-cli.sh", sh], ["install-cli.ps1", ps1]]) {
    assert.ok(!/\bnpm\b/i.test(source), `${name} gained an npm step`);
    assert.ok(!/\bnode\b/i.test(source), `${name} gained a node step`);
    assert.match(source, /curl|Invoke-WebRequest|iwr/i,
      `${name} no longer downloads a release asset — the install recipe changed`);
  }
  const cliBox = read("../docs/index.html").match(/<h3>CLI<\/h3>\s*<pre>([\s\S]*?)<\/pre>/)?.[1];
  assert.ok(cliBox, "landing CLI box missing");
  assert.ok(!/\bnpm\b/i.test(cliBox), "landing CLI box gained an npm step");
  assert.ok(!/\bnode\b/i.test(cliBox), "landing CLI box gained a node step");
  assert.match(cliBox, /cargo build --locked --release -p oxagent/,
    "landing CLI box lost the cargo build step");
  const guide = read("../docs/cli.md").replace(/\s+/g, " ");
  assert.ok(!/\bnpm (ci|install|run)\b/i.test(guide), "CLI guide gained an npm build step");
  assert.ok(!/\bnode\b/i.test(guide), "CLI guide gained a node step");
});

test("the landing desktop box carries the README's Tauri prerequisites pointer", () => {
  const readme = read("../README.md");
  const landing = read("../docs/index.html");
  // The README links the macOS section of the prerequisites page; the landing
  // box links the page itself. Compare the page, not the fragment.
  const target = readme.match(/\((https:\/\/v2\.tauri\.app\/start\/prerequisites\/?)(?:#[a-z-]+)?\)/)?.[1];
  assert.ok(target, "README lost the Tauri prerequisites link");
  assert.ok(landing.includes(`href="${target}"`),
    "landing desktop box lost the Tauri prerequisites pointer the README documents");
});

test("platform support names the CI workflow that builds Linux and Windows", () => {
  // `.github/workflows/ci-min.yml` runs the workspace and the desktop shell on
  // ubuntu-latest and windows-latest. The README's table is a claim about what
  // builds and tests here, so it must point at that run instead of asking for a
  // machine nobody has booted.
  const readme = read("../README.md");
  assert.match(readme, /\]\(\.github\/workflows\/ci-min\.yml\)/,
    "README should link the Linux/Windows matrix without claiming the current revision passed");
  assert.ok(!/still need a real Windows machine/i.test(readme),
    "README claims the Windows shell is unverified while ci-min.yml builds and tests it");
  const contributing = read("../CONTRIBUTING.md");
  assert.match(contributing, /ci-min\.yml/,
    "CONTRIBUTING should name the workflow as the Windows gate");
  const workflow = read("../.github/workflows/ci-min.yml");
  for (const platform of ["ubuntu-latest", "windows-latest"]) {
    assert.ok(workflow.includes(platform), `ci-min.yml lost the ${platform} leg the README cites`);
  }
  assert.match(workflow, /working-directory: apps\/oxagent-desktop-tauri\/src-tauri\s*\n\s*run: cargo test/,
    "ci-min.yml no longer runs the desktop shell's test suite — the README's claim would be empty");
});


test("config reference names the real hook variables and referenced sections", () => {
  const reference = read("../docs/config-reference.md");
  const hook = read("../crates/tools/src/builtin/post_run.rs");
  const names = [...new Set(hook.match(/\bOXAGENT_HOOK_[A-Z_]+\b/g))];
  assert.ok(names.length > 0, "hook environment reference missing from implementation");
  for (const name of names) assert.ok(reference.includes(`\`${name}\``), `${name} missing from reference`);
  assert.doesNotMatch(reference, /OXMARK_HOOK_/);
  for (const section of ["mcp", "benchmark.pier"]) assert.ok(reference.includes(`## \`[${section}]\``));
});

test("desktop release and full CI carry the native speech build prerequisites", () => {
  const minimal = read("../.github/workflows/ci-min.yml");
  for (const name of ["ci", "release"]) {
    const workflow = read(`../.github/workflows/${name}.yml`);
    const packages = workflow.split("\n").find((line) => line.includes("apt-get install") && line.includes("libwebkit2gtk"));
    assert.ok(packages, `${name} is missing the desktop prerequisites step`);
    for (const pkg of ["libasound2-dev", "libssl-dev", "libclang-dev", "cmake"]) {
      assert.ok(minimal.includes(pkg) && packages.split(/\s+/).includes(pkg), `${name} is missing ${pkg}`);
    }
    const llvm = minimal.split("\n").find((line) => line.includes("LIBCLANG_PATH="))?.trim();
    assert.ok(llvm && workflow.includes(llvm), `${name} is missing the Windows bindgen LLVM path`);
  }
});
