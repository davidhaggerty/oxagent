# Building from source and contributing

Contributions are not being sought at this stage. Pull requests may go
unreviewed for long stretches or be closed without a detailed explanation.
External code contributions are closed for now. Feedback, bug reports, and
feature suggestions are welcome. Any contribution you do submit is offered
under the project's [OxAgent Public License 1.1.0](LICENSE), and the
maintainer is not obligated to accept it.

## Building from source

For local desktop installers, use the [source install commands](README.md#install-the-desktop-app-from-source).
For development, install Rust 1.96+, Node.js 26+ with npm, and the
[Tauri prerequisites for your OS](https://v2.tauri.app/start/prerequisites/).
On Linux, install `libdbus-1-dev` and `pkg-config` (Debian/Ubuntu names) for
native dependencies and `bubblewrap` for the preferred sandbox backend. The
desktop shell needs the WebKitGTK toolchain and its build tools — the same set
CI installs on `ubuntu-latest`:

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev libjavascriptcoregtk-4.1-dev \
  libsoup-3.0-dev libgtk-3-dev libglib2.0-dev librsvg2-dev patchelf pkg-config \
  libdbus-1-dev libssl-dev libasound2-dev libxdo-dev libclang-dev cmake bubblewrap
```

The shell binary resolves its gateway from the staged resource, so run the
packaging hook before the shell build (`OXAGENT_GATEWAY_BINARY=<path>` stages an
already-built gateway, and the hook still runs its `config check` preflight).
A headless Linux run needs an X server (`xvfb-run -a`) and, on a machine without
GPU acceleration, `WEBKIT_DISABLE_COMPOSITING_MODE=1`; the gateway still binds
loopback and answers `/health`. On Windows, install Git for Windows and LLVM,
and use a Rust MSVC toolchain. Make sure bindgen can find LLVM; for a default
LLVM installation, run `export LIBCLANG_PATH="C:/Program Files/LLVM/bin"` in
Git Bash before building. For the development commands below, use
`./target/release/oxagent.exe` instead of `./target/release/oxagent`. Windows
tool isolation is advisory, not OS-enforced containment.

From the repository root:

```bash
cd apps/oxagent-desktop-tauri
npm ci
npm run web:build
cd ../..
cargo build --locked --release -p oxagent
./target/release/oxagent config show > /dev/null
cd apps/oxagent-desktop-tauri
npm run dev
```

Build the web frontend before the `oxagent` binary because the binary embeds
it. Repeat both builds after pulling source changes. `npm run dev` opens the
Tauri window with frontend hot reload and prepares the local server. On Linux
this is a working development path (build, lint, tests, and a boot with its
gateway verified under `xvfb-run`), not a verified installer.

The packaging hook checks the target profile and stages the server for Tauri.
If that profile fails validation, run `oxagent config check` and
`oxagent config migrate --dry-run` with the new binary to see what needs attention.
Don't delete your profile to get past the check.

To run alongside another copy, see the [isolated desktop workflow](apps/oxagent-desktop-tauri/AGENTS.md#gateway-dev-loop).
The desktop shell is a separate Cargo project with its own manifest and lockfile.

## Build and test checks

From the repository root:

```bash
cargo fmt --all
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-worktree.sh
bash scripts/check-agents-md-size.sh
bash scripts/check-comments.sh
bash scripts/check-architecture.sh --enforce all
bash scripts/check-deps.sh
bash scripts/check-notices.sh
bash scripts/bump-version.sh --check
```

`scripts/check-deps.sh` is the dependency advisory gate and needs
`cargo install cargo-audit --locked` once. It fails on a known-vulnerable crate
in `Cargo.lock`; a finding is waived only with a written reason in
`.cargo/audit.toml`.

`scripts/check-notices.sh` needs
`cargo install cargo-about --version 0.9.2 --locked --features cli`. It renders
the third-party notices the desktop bundles ship and fails when
`apps/oxagent-desktop-tauri/src/third-party-notices.txt` is stale, or when the
generator cannot read a fixture path the tree moved.

Every PR bumps the patch version (`bump-version.sh`), which is the archive's
build counter; release cadence and the 1.0 gate are in
[releasing](docs/releasing.md#version-and-release-cadence).

`.github/workflows/ci-min.yml` runs the same pipeline, plus the desktop shell's
`cargo check` and `cargo test`, on `ubuntu-latest` and `windows-latest`. It is
dispatch-only, so start it against the branch you are shipping:

```bash
gh workflow run ci-min.yml --ref <branch>
```

On Linux, run the workspace suite on a host or in a VM where bubblewrap can
create namespaces. A container that blocks namespace creation cannot verify
sandboxed commands or post-run hooks. Check the test environment first:

```bash
bwrap --unshare-pid --unshare-ipc --unshare-uts --unshare-cgroup --unshare-net \
  --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp -- /bin/true
```

If this fails, use a Linux runner that supports bubblewrap rather than disabling
the sandbox. If parallel SQLite tests exhaust file descriptors, run the suite
with a higher open-file limit where available (for example, in a dedicated test
shell with `ulimit -n 16384`).

Desktop frontend checks:

```bash
cd apps/oxagent-desktop-tauri
npm ci
npm test
npm run web:build
```

### Checking Windows from another platform

The Rust half needs no Windows machine. `cargo-xwin` supplies the MSVC CRT and
SDK headers, so the workspace type-checks and lints for the Windows target from
Linux or macOS (install `clang` and `lld` on the host first):

```bash
cargo install cargo-xwin --locked   # once
rustup target add x86_64-pc-windows-msvc
cargo xwin check --workspace --locked --target x86_64-pc-windows-msvc
cargo xwin clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
```

The desktop shell checks the same way once its speech plugin is stubbed. That
plugin (`tauri-plugin-stt`) compiles whisper.cpp through bindgen and cmake, so
on a non-Windows host it fails before any shell source is compiled. Point a
scratch copy of `apps/oxagent-desktop-tauri/src-tauri` at a stub crate that
exposes `init()` and the `metal` feature name, via `[patch.crates-io]`, drop
`stt:default` from `capabilities/default.json` in that copy, stage the
resources (`node scripts/prepare-release-resources.mjs`), and then run
`cargo xwin check` and `cargo xwin clippy --all-targets -- -D warnings` in it.

What this cross-check verifies is the Rust half with the speech plugin stubbed
out. The gate that builds the real thing is
[`ci-min.yml`](.github/workflows/ci-min.yml): its `Desktop shell
(windows-latest)` job compiles the bundled whisper.cpp through cmake and the
runner's LLVM, links the shell's test binaries, and runs them — green on `main`
alongside the Linux leg. What remains unverified is everything runtime: a
packaged MSI/NSIS installer, the WebView2 runtime, signing, and a launch on a
real desktop.

For shell changes, check the separate Cargo project from the repository root:

```bash
cargo check --manifest-path apps/oxagent-desktop-tauri/src-tauri/Cargo.toml
cargo clippy --manifest-path apps/oxagent-desktop-tauri/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path apps/oxagent-desktop-tauri/src-tauri/Cargo.toml
```

See [AGENTS.md](AGENTS.md) for the repository map, worktree rules, and checks
by change type. The [desktop guide](apps/oxagent-desktop-tauri/AGENTS.md) covers
accessibility and live UI checks. See [SECURITY.md](SECURITY.md) for the optional
private security reporting channel.
