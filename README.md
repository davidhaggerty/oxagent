<p align="center">
  <img src="assets/logo.png" alt="OxAgent ox mascot" width="150">
</p>
<h1 align="center">OxAgent</h1>

**[OxPL-1.1 — No Anthropic or Claude](LICENSE#no-anthropic-or-claude)**

OxAgent is source-available for personal, professional, and internal business use.
Anthropic, PBC receives no license. Do not submit OxAgent code to Claude or knowingly
use OxAgent to access Anthropic services, even through a gateway.

OxAgent is a local-first platform for coding with agents and comparing models.

**OxAgent Desktop** is the app for day-to-day work: chat with an agent, review
its edits, browse files, and run commands without leaving your project. Use a
local model or connect a hosted provider. The **OxAgent CLI** (`oxagent`) uses
the same **OxLoop** runtime, and **OxMark** runs benchmarks across models.

[Get started](#get-started) · [Enable Grug Swarm](#how-to-enable-grug-swarm) · [Compare models](#compare-models-with-oxmark) · [CLI guide](docs/cli.md)

Download an installer from [Releases](https://github.com/davidhaggerty/oxagent/releases/latest)
or [build from source](#install-the-desktop-app-from-source) for changes not yet in a release.

![OxAgent Desktop chat and a Git diff in Review](assets/screenshots/chat.png)

*Sample project. See [how the screenshots were made](assets/screenshots/README.md).*

## The desktop workspace

- **Chat in your project.** Keep related threads together, attach images, audio,
  or text files, and use the integrated terminal. Choose a model and thinking
  level from the composer.
- **Review as you go.** Open **Review** for edits, **Explorer** for files, and
  **Canvas** for a live preview. Use `/plan` to ask for a proposal before edits.
  Approval prompts, checkpoints, and `/undo` give you ways to control changes.
- **Make it yours.** Choose a light, dark, or system theme. Set a default voice
  for replies with **Settings → Persona**.

| Browse files in Explorer | Preview a page in Canvas |
|---|---|
| ![Explorer with a Markdown file open](assets/screenshots/files-light.png) | ![Canvas showing the sample trail page](assets/screenshots/canvas.png) |

## Grug Swarm

Give one model the overall task and let it hand independent pieces to workers.
Background results reach the lead model between steps without interrupting its
work. Open a worker’s thread to see what it did. Workers that edit in separate
Git worktrees leave changes you can review before bringing them back.

### How to enable Grug Swarm

1. [Connect a model and open a project](#connect-a-model-and-open-a-project).
   Open a chat and pick the model that will lead the work.
2. In the row below the message box, open **Grug swarm**. When it's off,
   only the icon shows. Hover over it to see **Grug swarm: Grug swarm off**.
3. Choose **Grug swarm on**. The label now appears beside the icon. Send a
   message as usual. The lead decides when to delegate, so a simple question
   may not start any workers.

Try a read-only task: “Have one worker check the README's install steps against
our build scripts and another check the links. Report discrepancies without
editing files.” Open **Grug swarm → Show delegations** to see who took each task.

- **Make it the default:** Set **Settings → Advanced → Grug Swarm by default**
  to **On**. New and existing chats follow it unless you've chosen On or Off in
  that thread. Choose **Grug swarm → Use Settings default** to clear that choice.
- **Launch just one task:** Choose **Grug swarm → Run as Swarm…** and send your
  goal. This needs a Git repository with at least one commit. Read-only
  delegation in ordinary chat works without Git.
- **Choose workers or adjust access:** Open **Grug swarm → Advanced → Workers &
  permissions…**. See the [Grug Swarm guide](docs/grug-swarm.md) for setup and
  how to review changes.

To allow more than 64 workers, open **Workers & permissions…**, set **Worker
ceiling** (up to 2,048), then choose **Save worker ceiling**. Set **Worker slots**
for the thread separately. [See limits and costs](docs/grug-swarm.md#worker-limits).

### Follow the workers

![Two delegated tasks and worker notes in Swarm activity](assets/screenshots/swarm-board.png)

*Open **Show activity** to see what each worker is doing and read their notes
in the **Wave channel**.*

![Three workers running side by side, with the lead model's own turn beside them](assets/screenshots/swarm-run-view.png)

*While workers run, the thread becomes a live card per worker, with the lead's
turn alongside. Choose **Transcript** to read the chat without leaving the run.*

![A worker’s thread and the worker list in the sidebar](assets/screenshots/swarm-worker.png)

*Choose **Open thread** to follow a worker’s conversation and tool activity.*

You can also open **Delegations** from **Details** on the worker strip or from
the worker count in Command Center. The **Wave channel** is available only in a
launched Swarm with the shared channel enabled.

## Compare models with OxMark

Open **Bench** to give models the same tasks and compare what they produce.
**New Benchmark** opens a benchmark-mode chat: describe what to measure and the
agent drafts the suite for you to review. Fine-tune the exact fields in the
editor (**Build by hand**, or a suite's **Edit fields**), or start from a
built-in suite. Open a scorecard to see individual task results; use
**Analytics** for trends across runs. You don't need to run benchmarks to use
chat or review code.

For a run with multiple samples, open a cell’s **Transcript** and pick a sample.
Use **Compare this run** to inspect the outputs, or **Compare artifacts side by
side** in the run menu to view the captured HTML previews together. Each sample
that captured a preview can open in its own Canvas tab.

![The Bench tab's benchmark suites and definitions](assets/screenshots/benchmarks.png)

See [benchmark templates and scoring](docs/advanced-usage.md#built-in-templates).

### Jade pagoda showcase

The `jade-pagoda-garden` suite gives models the same brief: build an interactive
voxel garden around a pagoda. These 18-second orbits show what a local model and
a cloud model built from that brief. The suite uses human review rather than
an automatic grade; these clips are examples, not rankings.

| Qwen4-35B-A3B · Local (`UD-IQ2_M`) | DeepSeek Flash · Cloud |
|---|---|
| [![Qwen4's jade-roofed pagoda among pink blossoms — watch the orbit](https://djhaggerty.com/jade-pagoda/qwen4.jpg)](https://djhaggerty.com/jade-pagoda/qwen4.mp4) | [![DeepSeek Flash's pagoda on a floating island — watch the orbit](https://djhaggerty.com/jade-pagoda/deepseek-flash.jpg)](https://djhaggerty.com/jade-pagoda/deepseek-flash.mp4) |
| [Watch Qwen4's orbit](https://djhaggerty.com/jade-pagoda/qwen4.mp4) | [Watch DeepSeek Flash's orbit](https://djhaggerty.com/jade-pagoda/deepseek-flash.mp4) |

[**Jade Pagoda Garden — full benchmark results**](https://djhaggerty.com/projects/oxagent/jade-pagoda-garden)
has the full model comparison, run statistics, and 4K videos. The
[earlier Canvas captures](assets/screenshots/README.md#archived-pagoda-showcase)
remain in the screenshot archive.

The [Clockwork Cascade benchmark](docs/clockwork-cascade-benchmark.md) uses the
same human-review workflow to compare animated Three.js marble machines,
without a voxel constraint. The [Abyssal Bloom benchmark](docs/abyssal-bloom-benchmark.md)
evaluates procedural underwater ecosystems, including observable ecology and
viewer interaction. [Harmonic Wonderland](docs/harmonic-wonderland-benchmark.md)
challenges models to build a third-person musical fantasy world. Both guides
include playable reference apps.

## Platform support

**macOS on Apple Silicon is the primary desktop target.** Linux and Windows
builds are experimental. The [Linux and Windows CI workflow](.github/workflows/ci-min.yml)
checks the Rust workspace and runs the desktop shell tests, and the
[release workflow](.github/workflows/release.yml) builds and publishes their
installers on every release — but neither installs the app nor launches it in a
desktop session.

| Platform | Native desktop status |
|---|---|
| macOS (Apple Silicon) | Local DMG build and packaged startup tested. Signed and notarized downloads are unverified. |
| macOS (Intel) | Desktop build, installation, and launch are unverified. |
| Linux | **Experimental.** CI builds, publishes a `.deb` installer; on Ubuntu 24.04 ARM64 the shell also started with a gateway under a headless X server. Installation and launch on real hardware are unverified. |
| Windows | **Experimental.** CI builds, publishes an NSIS `.exe` installer; installation and WebView2 launch on real hardware are unverified. |

Desktop support is separate from [CLI source builds](docs/cli.md#install-and-configure)
and the [paired browser interface](#browser-access-and-device-pairing).

Voice dictation in the desktop shell is macOS-only in this preview: the composer
dims its mic on Linux and Windows, where no verified microphone path ships. The
paired browser page keeps the browser's own speech recognition instead.

Public web search stays available without an approval prompt by default. For
private workspaces, see [web tool permissions](docs/config-reference.md#web-tool-permissions)
and the [Full Access boundaries](docs/runtime-contracts.md#web-and-durable-instruction-boundaries).

## Get started

For ChatGPT subscription access, see [ChatGPT sign-in](docs/cli.md#chatgpt-sign-in). If the desktop reports `invalid_grant`, start sign-in again and use the new browser tab. The reasoning picker offers model-specific levels for supported Responses models. Max selects the highest supported effort on those models.

### Install the desktop app from source

Install **Git**, **Rust 1.96+**, and **Node.js 26+** with npm. On macOS,
install the Xcode Command Line Tools (`xcode-select --install`). On Debian or
Ubuntu, install the WebKitGTK and native build packages. On Windows, use Git
Bash with the MSVC Rust toolchain, Visual Studio C++ Build Tools, WebView2,
and LLVM. See the [native build dependencies](CONTRIBUTING.md#building-from-source)
and [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for setup.

Clone the repository and run the source installer script from its root. In an
existing checkout, pull the source changes you want and rerun the last command.

```bash
git clone https://github.com/davidhaggerty/oxagent.git
cd oxagent
bash scripts/install-from-source.sh
```

On Windows, clone into a short path such as `C:\src\oxagent` to avoid MSVC
path limits. For a deep checkout, set `export CARGO_TARGET_DIR=C:/oxbuild`
in Git Bash before running the script. Use a dedicated writable directory.
The installer uses LLVM in `C:/Program Files/LLVM/bin` by default; for a
custom LLVM installation set `LIBCLANG_PATH` to the folder containing
`libclang.dll`.

The script builds the web frontend and bundles the local gateway with the
app. It checks the target OxAgent profile before packaging and prints the
installer path. Open the installer, then launch OxAgent from the OS app menu.

| Platform | Install and run |
|---|---|
| macOS (Apple Silicon) | Open `apps/oxagent-desktop-tauri/OxAgent-local.dmg`, drag OxAgent into Applications, then open it from Applications. |
| Debian/Ubuntu (experimental) | From the repository root, install the generated package with `sudo apt install ./target/release/bundle/deb/<package>.deb`, using the filename the build produced. Open OxAgent from the app launcher. |
| Windows (experimental) | Run the setup `.exe` printed by the script (default: `target/release/bundle/nsis/`), then open OxAgent from the Start menu. |

Source-built installers are unsigned and have automatic updates disabled. Quit
OxAgent before replacing an installed copy. The installed desktop app starts
its own gateway when it opens.

**Windows x64 prebuilt alternative:** From the checkout, run
`./scripts/install.ps1` in PowerShell to download and silently install the
latest public release instead of compiling this checkout. Both paths use
an NSIS setup executable, not an MSI.

### Run the CLI from source

For terminal-only use, install Git, Rust, and the native dependencies for your
platform. From the checkout root, build and configure the CLI.

```bash
cargo build --locked --release -p oxagent
./target/release/oxagent onboard
./target/release/oxagent agent -i
```

On Windows, use `oxagent.exe`. The CLI-only build skips the desktop installer.
If you also want the paired browser UI, build the web frontend before building
the CLI so the gateway embeds it. See the [CLI guide](docs/cli.md#install-and-configure)
and [desktop development steps](CONTRIBUTING.md#building-from-source).

### Connect a model and open a project

1. In the lower-left **Settings** menu, open **Providers…** and add a connection.
   Start your model server first if it's local; for a hosted service, enter its
   key or use sign-in where offered. Use **Detect Models** to find a model.
2. Choose **New Project…** to open a folder or create a project.
3. Pick a model in the composer and describe what you want done. Use `/plan` if
   you want to see the approach before the agent edits anything.

See [provider and configuration details](docs/advanced-usage.md#configuration).

## Browser access and device pairing

**Experimental · trusted networks and devices only.** The browser companion
lets a paired phone or laptop access your OxAgent sessions. Keep the gateway
on your machine unless you need remote access; don't expose it to the public
internet. Use HTTPS on a trusted local network or private VPN.

In OxAgent Desktop, open **Settings → Basic → Pair a Device**, then select
**Arm Pairing** when you're ready to scan the single-use QR code. OxAgent
provides no public tunnel or relay. See [how to pair and revoke access](docs/advanced-usage.md#pairing-and-network-access).

## Privacy and control

Project history is stored on your machine. A hosted model receives your prompts
and any project content included in them. Local models keep that traffic local,
but tools with network access can still make requests. OxAgent has no built-in
telemetry. See [privacy and access controls](docs/advanced-usage.md#privacy-and-access)
and the [security policy](SECURITY.md).

Local also means local until you say otherwise: sessions, transcripts, and run
diagnostics live in one SQLite database on your machine, and nothing expires
unless a retention scope says so. The defaults are conservative —
Settings → Basic → **Data & retention** ages out run diagnostics (30 days) and
stale backup copies (90 days, newest always kept); archived sessions and
benchmark runs keep forever (`0`), and a transcript is deleted only with the
archived session that owns it. `oxagent memory purge` (or the card's
**Purge now…**) reclaims space on demand. See
[storage and retention](docs/sqlite-memory-plan.md#age-based-retention-memoryretention).

## CLI and automation

Use `oxagent agent -i` for an interactive terminal session or `oxagent --help`
for scripting and benchmark commands. See the [CLI guide](docs/cli.md).

## More details

- [Advanced usage](docs/advanced-usage.md): access settings, model routing, audio
  input, skills, external tools, and benchmark templates.
- [Config reference](docs/config-reference.md): every setting, its default, and
  what it does — the long form of the `oxagent.toml` example.
- [How OxAgent is built](docs/architecture-overview.md): desktop app, local
  server, command line, and shared storage.
- [Canvas orbit video](docs/canvas-orbit-video.md): cut one labeled,
  side-by-side orbit clip of HTML artifacts for a model comparison.
- [Release notes (0.6.0)](docs/release-notes-0.6.0.md): Grug worker limits,
  chat-first benchmarks, provider migration and upgrade instructions.
- [Release notes (0.5.2)](docs/release-notes-0.5.2.md): the instruction-authority,
  live-turn, and benchmark release.
- [Release notes (0.3.0)](docs/release-notes-0.3.0.md): the runtime
  rearchitecture release, kept as history.
- [Building from source](CONTRIBUTING.md): packaging and repository checks.

## Project status

OxAgent is a personal project, published as-is under the
[OxAgent Public License 1.1.0](LICENSE) (OxPL-1.1), source-available and not
open source, with no warranty. Development happens as the maintainer’s time
and interest allow; there is no support commitment or guaranteed response time.

Created by [David J Haggerty](https://github.com/davidhaggerty).


Existing TOML profiles still open without migration. To optionally remove the
legacy provider mirror, see [the SQLite provider cutover](docs/cli.md#move-an-existing-provider-catalog-to-sqlite-only-settings).
