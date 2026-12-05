# Changelog

Notable user-facing changes to OxAgent are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). OxAgent uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); before 1.0, minor
releases may include breaking changes.

## [Unreleased]

### Added

- **A publish now builds its own release.** The **Release** workflow runs on the
  mirror's own publish push: it reads the version from the desktop manifest,
  creates the `v<version>` tag on the published commit, and builds the source
  archive, desktop bundles, and standalone CLI archives into one draft release.
  A digest that does not bump the version releases nothing, and missing signing
  credentials fail before any platform runner starts. See
  [what a publish releases](docs/releasing.md#what-a-publish-releases).

### Changed

- **The macOS bundle declares macOS 11 as its minimum.** `bundle.macOS` was
  absent, so Tauri used its default `minimumSystemVersion` of `10.13`, which sets
  `MACOSX_DEPLOYMENT_TARGET=10.13` for the whole build. whisper.cpp (via
  `whisper-rs-sys`) uses `std::filesystem`, and libc++ marks that API unavailable
  before macOS 10.15 — so the Apple Silicon release build failed with 20 errors
  in `ggml-backend-reg.cpp`. 11.0 is the right floor anyway: Apple Silicon
  hardware has no older macOS.
- **The shipped desktop build offers its update check.** The in-app check is a
  build-time opt-in (`VITE_OXAGENT_UPDATER_ENABLED`, read by `updater.js`), and
  the release workflow built the frontend without it — so every signed bundle
  would have shown Settings → Updates dimmed with "Automatic updates aren't
  available in this build." The workflow now sets the flag for the desktop build,
  which is what `docs/releasing.md` already said it did; source installs keep the
  check off.
- **The updater signing key is rotated and shared by both repos.** The desktop
  app embeds the public half of the key that signs update bundles, and this
  release carries a new pair; the private half is installed in the mirror's *and*
  the archive's `TAURI_SIGNING_PRIVATE_KEY`, so a build in either repo signs
  bundles the app trusts. A build installed before this change cannot verify a
  bundle signed by the new key, so it re-installs once — there are no published
  installs to migrate.
- **Voice dictation is macOS-only in this preview, and says so.** The composer's
  mic is dimmed and inert on Windows and Linux desktop builds, where no
  verified microphone path ships, instead of arming a control whose every click
  failed at capture time. The browser companion keeps its own speech engine on
  every platform, and ⌥V/Alt+V is released where dictation cannot start.

### Fixed

- **A benchmark cell's artifact now carries the library its page imports.** A
  cell's workspace *is* its fixture tree, so the vendored files sit at
  `<cell>/vendor/…` — but capture only looked under the brief's
  `fixtures/<ref>/…` path, so a jade-pagoda cell stored 17 HTML files and no
  three.js, and every preview opened blank. Capture now walks the nested path
  first and falls back to the cell root, and the jade-pagoda brief imports
  `./vendor/…`, the path that actually exists in a cell.
- **A page whose own files are missing no longer reports `renders`.** The
  render check resolves the `./`/`../` specifiers a page names (import map,
  import specifiers, `src`/`href`) on disk before starting a browser, and names
  the first miss instead of passing it. A page whose module import 404s used to
  pass because one line of hint text supplied enough pixel variance to clear
  the blank threshold.
- **A page with an import map is no longer reported as a syntax error.** The
  syntax gate parsed every `<script>` body as JavaScript, so the JSON inside
  `<script type="importmap">` failed with `Unexpected token ':'` — the exact
  pattern the jade-pagoda brief tells a model to write. Only JavaScript blocks
  (no `type`, `module`, `text/javascript`) are judged now; import maps and data
  blocks are left to the browser.

## [0.5.0] — First public source preview

### Highlights

- **OxAgent Desktop:** Chat with local or hosted models, review edits, browse
  project files, run commands, and preview your work in Canvas. Plan mode,
  approval prompts, and checkpoints help you control changes.
- **Grug Swarm:** Delegate independent work to agents in separate Git worktrees,
  then review their changes before bringing them back.
- **CLI and OxMark:** Use the same agent runtime from `oxagent`, or compare models
  on built-in and custom benchmark suites with OxMark.

### Availability and limitations

- Build from source using the [setup guide](README.md#get-started). Signed
  downloads and automatic updates are not part of this preview. Apple Silicon
  macOS is the primary desktop target; Linux and Windows are experimental.
- The browser companion is experimental. Pair only devices you trust, use HTTPS
  on a trusted network or private VPN, and do not expose the gateway to the
  public internet. See [browser access and device pairing](README.md#browser-access-and-device-pairing).
- OxAgent is source-available under the [OxPL-1.0 license](LICENSE).

### Upgrading from a development build

- If you used a build from before the OxMark-to-OxAgent rename, the app can
  migrate the old config and default database directories at startup when the
  new directories do not already exist. See [data locations and migration](docs/runtime-contracts.md#config).
