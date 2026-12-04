# Releasing OxAgent

Public source and a packaged desktop release are separate milestones. The
README describes source builds until a public binary release is available.

Before changing repository visibility, review every remote branch, tag, and
retained pull-request revision for secrets and private material, including
historical screenshots. Review third-party source and contribution rights.
The project license is OxPL-1.0 (source-available, not open source); a
license scanner is supporting evidence, not a substitute for resolving an
actual provenance concern.

## Version and release cadence

The published version is a compatibility signal, not a count of merges. Merged
pull requests never change it: the commit that cuts a release runs
`scripts/bump-version.sh <x.y.z>` once, `--check` confirms the eight tracked
locations agree, and the release tag carries that number. A build names its
commit beside the version (`oxagent --version`), so the numbering never has to
carry that job. The archive numbers its own private builds separately and may
count work there; see [the two lines](#the-archive-and-the-public-mirror).
Registry versions are immutable, so a number spent on a build is spent for
good. The 0.4.x line predates the mirror split, so its archive count was also
its public number and ran to 0.4.1114; 0.5.0 is the first version published on
the dense line.

A number is spent only once a tag and a published artifact exist beside it. An
unreleased version costs nothing and can be renamed until then; after
publication it is immutable.

Choose the number at release time from the delta since the last published
version; never accumulate it merge by merge. Twelve unrelated fixes shipped
together are one patch bump (`0.5.1`), because the digits describe compatibility
deltas, not quantity. Continuous and preview builds spend no published digits —
they carry the next release's version plus their commit, and a preview numbered
above the next real release blocks it, since the desktop updater compares
versions and treats the lower one as a downgrade. An archive build is never the
one handed to the updater, so its own number may sit above the public line.

- **Patch** (`0.5.1`): fixes, internal refactors, dependency updates, docs.
- **Minor** (`0.6.0`): new features, and before 1.0 also retired or renamed
  `config.toml` keys, changed defaults, and any break to a documented command.
- **Major**: a break after 1.0. Pre-1.0 has no major to spend, so an
  incompatible change is a minor bump.

### The archive and the public mirror

Development lives in the archive (`davidhaggerty/oxagent-archive`, private):
pull requests land there, and it numbers its own builds for its own convenience.
An archive version may count work — `0.5.12513` is a legitimate private number —
because nothing outside the archive ever compares it. The public mirror
(`davidhaggerty/oxagent`) is a publication target, not a development branch. It
receives one condensed digest commit per publish, so intermediate work stays
private and the mirror lags the archive by design. Publishes run through
`publish-public` (the dotfiles `publish-public-mirrors` skill): it builds the
digest from the archive tree and pushes it with the tag. The mirror takes no
direct pushes and no hand-made tags, and a publish that cannot run through that
tool is a blocker to report, not a reason to push by hand.

The two lines diverge on purpose, and only the published one is a promise. The
mirror's line is dense and moves one release step per publish: `0.5.0`, `0.5.1`,
`0.5.2` — one patch for a fix release, one minor for a feature release, never a
gap and never a skip. A publish is where the lines meet: the release commit
stamps that next dense number, the eight locations agree, the tag carries it, and
the digest ships the tree as it stands. The archive may count as high as it likes
between releases; that count never reaches the mirror, and the mirror's number
never has to be earned merge by merge. Twelve fixes merged over a month reach the
mirror as one patch bump, so anyone tracking it sees consecutive numbers. The
first publish is the initial snapshot of an empty mirror, and it carries the
first published version.

### What 1.0 promises

1.0 declares the *user-facing* contract stable: documented CLI commands and
flags, the `config.toml` keys in the config reference, and the layout of
release artifacts. It freezes no internals — `WORKSPACE_TOOL_SURFACE_VERSION`
may keep moving, and gateway routes remain client-internal.

Gate for 1.0, all at once:

- One full release cycle with no new `RETIRED_CONFIG_KEYS` entry and no
  incompatible change to a documented command.
- A build from each of the previous two minor releases upgrades cleanly onto
  the current schema, with a test that proves it.
- Clean installation verified on every supported platform, not cross-checked
  only.
- Compatibility and deprecation policy published here, and released versions
  linked from the changelog.

## License and source delivery

Install the workflow's prerequisites (Rust 1.96.0, Node.js 24, and
`cargo-about` 0.9.2). From the repository root:

```bash
cargo install cargo-about --version 0.9.2 --locked --features cli
npm ci --prefix apps/oxagent-desktop-tauri
node scripts/generate-notices.mjs
node scripts/generate-notices.mjs --check
node scripts/prepare-release-resources.mjs
```

`about.toml` covers normal and build dependencies on all release targets.
Original license/copyright files supplement harvested license texts.
`licenses/overrides.json` records checksummed upstream files for dependency
archives that omitted them; update these records when their versions change.
The About dialog presents the OxPL-1.0 text, rights, warranty notice, source
link, and dependency notices in both desktop and browser builds.

Tag only a reviewed, clean checkout whose eight version locations agree. Run
`bash scripts/bump-version.sh --check`, then, after creating the release tag,
run `node scripts/check-release.mjs "$RELEASE_TAG" --tag-only` with
`RELEASE_TAG` set to the matching `v<version>` tag. The **Release** workflow
is manually dispatched with that tag after it exists on GitHub. It packages
`oxagent-source-<version>.tar.gz` from that exact revision, with locked Rust
sources and frontend runtime package sources.
The source archive must remain downloadable beside the matching binaries.
See [SOURCE.md](../SOURCE.md) for rebuilding and network-service obligations.
The desktop and CLI archives contain `LICENSE`, `SOURCE.txt`, and dependency
notices. The shell installer retains them under `oxagent-licenses` next to
the installed CLI; the Windows installer extracts them into its install folder.

## macOS signing

Configure these GitHub secrets before requesting a macOS binary release:

- `APPLE_CERTIFICATE`: base64 export of a Developer ID Application certificate
  including its private key, in password-protected `.p12` format.
- `APPLE_CERTIFICATE_PASSWORD` and `APPLE_SIGNING_IDENTITY` (the full
  `Developer ID Application: …` identity).
- `APPLE_ID`, `APPLE_PASSWORD` (an app-specific password), and `APPLE_TEAM_ID`
  for notarization.
- `TAURI_SIGNING_PRIVATE_KEY`, matching the public key in `tauri.conf.json`;
  set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` if the key is password-protected.

Use GitHub's secret interface; never commit or paste these values into docs.
Apple Development and ad-hoc signing do not satisfy this distribution gate.
The release job imports the certificate into a temporary keychain, signs the
bundled gateway before the app, and deletes the keychain at job completion.
Standalone macOS CLI binaries are signed and submitted to notarization too.

Run `scripts/verify-macos-release.sh /path/to/OxAgent.app` after building. It
checks Developer ID signatures on the app and gateway, stapling, Gatekeeper,
and bundled license/source notices. Test installation and launch from the
downloaded archive on a separate profile before publishing the draft.
Supported build runners are `macos-15` for Apple Silicon and
`macos-15-intel` for the Intel CLI; no retired `macos-13` runner is used.

## Isolated updater verification

Settings disables the update check in browsers and in builds without an
update channel. The signed desktop release workflow sets
`VITE_OXAGENT_UPDATER_ENABLED=true` when building the frontend. Use the same
flag for the installed test build when exercising an isolated signed update.

Use a temporary updater key and a Tauri configuration overlay for tests.
Keep the production public key and endpoint intact. Install the test bundle
into a separate directory and use a separate config directory and port.
An actual newer build is required; changing a manifest's version alone does
not prove an upgrade.

Run the unit checks from the repository root:

```bash
node --test scripts/*.test.mjs apps/oxagent-desktop-tauri/scripts/*.test.mjs
```

Then serve the signed archive from the newer build. Set `INSTALLED_VERSION`
to the version of the app installed for the test, not the archive's version:

```bash
BUNDLE=/absolute/path/OxAgent.app.tar.gz CURRENT_VERSION="$INSTALLED_VERSION" \
  sh apps/oxagent-desktop-tauri/scripts/serve-updates.sh
```

The local server reads the archive's real version, requires a signature,
binds only to loopback, and serves `/latest.json` and the exact advertised
download URL. Use its endpoint only in the test configuration overlay.
Verify signed download, replacement of the isolated app, launch of the
updated build, and rejection of tampered archive bytes.

Tauri updater 2.10.1 uses filesystem renames between the installation and its
temporary directory on macOS. A different-volume `TMPDIR` produces a
cross-device error; this was reproduced during the release audit. Test the
installation volume and temporary directory together. External-volume
updates require resolving this upstream limitation before claiming support.

Local checks are the development gate. The workflow creates drafts only;
production notarization, clean-machine installation, public source access,
and a public updater check must all pass before a draft is published.
