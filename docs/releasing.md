# Releasing OxAgent

Public source and a packaged desktop release are separate milestones. The
README describes source builds until a public binary release is available.

Before changing repository visibility, review every remote branch, tag, and
retained pull-request revision for secrets and private material, including
historical screenshots. Review third-party source and contribution rights.
Keep the same OxPL version across private drafts. Advance it only when the
terms change from the last publicly released license, not for each PR or app release.

The project license is OxPL-1.1 (source-available, not open source); a
license scanner is supporting evidence, not a substitute for resolving an
actual provenance concern.

## Version and release cadence

The version bumps on every pull request: each PR runs
`scripts/bump-version.sh <x.y.z>` to advance the patch component (e.g. `0.5.2`
→ `0.5.3`), and `--check` confirms the eight tracked locations agree. On a PR branch, pass the base version
as a second argument (`--check 0.5.2`, for example) to reject a stale or
regressed version. The manually dispatched full CI checks branch versions
against main on ordinary branches, while release branches check that their
eight version locations agree without being required to outrun main's private
per-PR counter. A release publishes the
version in the selected archive branch, and the release tag carries that
number; the public line may therefore skip unpublished numbers. A build
names its commit beside the version (`oxagent --version`). Registry versions
are immutable, so only a published number is spent; skipped archive numbers
never reach the mirror. The 0.4.x line predates the mirror split, so its archive
count was also its public number and ran to 0.4.1114; 0.5.0 is the first
version published on the mirror's three-part line.

A number is spent only once a tag and a published artifact exist beside it. An
unreleased version costs nothing and can be renamed until then; after
publication it is immutable.

The patch component is the archive's per-PR counter: every merged pull request
bumps it once, so a thousand archive builds can sit between releases (a hundred
PRs take `0.5.2` to `0.5.102`). Minor and major still describe compatibility
deltas rather than quantity. Continuous and preview builds spend no published
digits — they carry the next release's version plus their commit, and a preview
numbered above the next real release blocks it, since the desktop updater
compares versions and treats the lower one as a downgrade. An archive build is
never the one handed to the updater, so its own number may sit above the public
line.

- **Patch** (`0.5.1`): the per-PR bump — fixes, internal refactors,
  dependencies, docs.
- **Minor** (`0.6.0`): new features, and before 1.0 also retired or renamed
  `config.toml` keys, changed defaults, and any break to a documented command.
- **Major**: a break after 1.0. Pre-1.0 has no major to spend, so an
  incompatible change is a minor bump.

### The archive and the public mirror

Development lives in the archive (`davidhaggerty/oxagent-archive`, private):
pull requests land there, and each PR bumps the patch so every private build has
its own number. Unpublished numbers are private to the archive and climb with
merged work; the public mirror (`davidhaggerty/oxagent`) is a publication
target, not a development branch. It receives one condensed digest commit per
publish, so intermediate work stays private and the mirror lags the archive by
design. Publishes run through `publish-public` (the dotfiles
`publish-public-mirrors` skill): it builds the digest from the archive tree and
pushes it to the mirror. The Release workflow creates the tag. The mirror takes
no direct pushes and no hand-made tags, and a publish that cannot run through
that tool is a blocker to report, not a reason to push by hand.

The two lines diverge on purpose, and only the published one is a promise. A
publish is where the lines meet: the version in the archive tree is the one the
mirror publishes, the eight locations agree, the tag carries it, and the digest
ships the tree as it stands. Because the archive bumps the patch on every PR,
the mirror's line may skip unpublished numbers — `0.5.0`, then `0.5.12` after
twelve archive PRs — and never decreases. Unpublished numbers were never spent.
The first publish is the initial snapshot of an empty mirror, and it carries the
first published version.

### Cutting an unpublished minor release

The default source is private `main`. If its per-PR counter has advanced past
an unpublished minor version, cut a private release-only branch from the
reviewed archive commit (for example, `release/0.6.0-fresh`). Never rewind `main`
or merge a lower version back into it. Carry fixes and documentation back
through normal PRs with advancing versions, excluding the release renumbering.

1. Check public tags, drafts and published artifacts, including the updater
   channel. Stop if the number is taken or a distributed build would see a
   downgrade. A tag alone can already point at a different tree.
2. Set the branch version with `bash scripts/bump-version.sh 0.6.0`. Run
   `bash scripts/bump-version.sh --check 0.5.2` against the **last public
   release** in this example, then run the full local checks on the candidate.
   The ordinary PR check against private main still applies to every main PR.
3. After review, verify the clean candidate commit equals the private remote
   branch tip. Check `publish-public status --source-branch release/0.6.0-fresh`.
   The publisher reads the remote branch, not the working directory. Use the
   same explicit source branch for the authorized digest publish; omitting it
   would release the version on main instead.
4. Verify the mirror tree, tag and draft assets against the candidate. Test
   the signed upgrade from the last public version before releasing the draft.

### Native CI diagnostics

For a private release branch, use the existing **CI (minimal)** dispatcher to
isolate Linux and Windows Rust failures without rebuilding the desktop or
running macOS. After the branch with the workflow change is pushed, for example:

```bash
gh workflow run ci-min.yml --ref release/0.6.0 -f tests=true -f shell=false -f clippy=false
```

This uses GitHub-hosted minutes. The optional test step defaults off in minimal
CI. Both workflows use `--no-fail-fast` to collect failures from later crates in
the same run; any failure still fails the job. Diagnostics are not a substitute
for full **CI**, which runs the tests unconditionally on all three platforms.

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

Install the workflow's prerequisites (Rust 1.100.1, Node.js 26, and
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
The About dialog presents the OxPL-1.1 text, rights, warranty notice, source
link, and dependency notices in both desktop and browser builds.

Tag only a reviewed, clean checkout whose eight version locations agree: run
`bash scripts/bump-version.sh --check`, then, on the published commit,
`node scripts/check-release.mjs "$RELEASE_TAG" --tag-only` with `RELEASE_TAG`
set to the matching `v<version>` tag.

## What a publish releases

A publish is one `publish-public` digest push to the mirror's `main`, and the
**Release** workflow turns that push into the release: it reads the version
from `apps/oxagent-desktop-tauri/package.json`, creates the `v<version>` tag on
the published commit when the tag is absent, and builds the source archive
and the desktop installers into one **draft** release: Apple Silicon `.dmg`,
Windows x86_64 NSIS `.exe`, and Debian/Ubuntu amd64 `.deb`. Signature files,
`latest.json`, and the signed macOS app archive support in-app updates; they
are not separate installers. The release does not build standalone CLI
archives; the CLI is still available [from source](cli.md).
`scripts/plan-release.mjs` makes that decision and is unit-tested; the workflow
only creates drafts, so publishing one stays an operator act. The release body
states the platform posture, because the installers and the caveat have to ship
together: macOS on Apple Silicon is the primary desktop target, and the Linux and
Windows desktop bundles are experimental — built, bundled and published by CI,
never installed or launched on real hardware.

The workflow runs automatically on the public mirror only — a branch or tag
push in the private archive is development and builds nothing. A manual
`workflow_dispatch` with a tag rebuilds anywhere; its `force` input rebuilds a
tag whose release is already published, `skip_macos` releases without the macOS
desktop bundle, `only_macos` rehearses macOS signing and notarization without
building the other installers, and `plan_only` creates the tag and stops
before any build. The plan job reads
`scripts/plan-release.mjs` from the ref the run was dispatched on, not from the
tag, so a rehearsal input can be used against a tag cut before that input
existed; every build job still checks out the tag.

What follows from the version line:

- A digest that does not bump the version releases nothing: the tag is already
  published, so the plan job reports it spent and stops. Twelve merged PRs
  advance the patch twelve times in the archive but reach the mirror in one
  publish, as the tree's current version.
- Missing signing credentials fail in the plan job, before any platform runner
  is reserved, so a mistyped secret costs seconds rather than two platform
  builds. The macOS and updater credentials below must exist in the mirror's
  own repository secrets.
- The macOS bundle follows that credential set: a publish with no Apple
  credentials (or a half-configured set) releases the source archive, the Linux
  and Windows desktop installers instead of failing. An
  unsigned bundle Gatekeeper refuses is worse than no bundle. `skip_macos` does
  the same deliberately, and installing the credentials needs no workflow edit —
  the next publish carries the bundle.
- CI creates the tag from the published commit, so the tag, the archives, and
  the source offer always describe one revision.

Every release has a manual gate: notarized bundle,
clean-machine install, updater check, and the source archive downloadable
beside the binaries, all verified on the draft before it is published.
The source archive must remain downloadable beside the matching binaries.
See [SOURCE.md](../SOURCE.md) for rebuilding and network-service obligations.
The desktop bundles contain `LICENSE`, `SOURCE.txt`, and dependency notices.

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

Run `scripts/verify-macos-release.sh /path/to/OxAgent.app` after building. It
checks Developer ID signatures on the app and gateway, stapling, Gatekeeper,
and bundled license/source notices. Test installation and launch from the
downloaded archive on a separate profile before publishing the draft.
The macOS release uses `macos-15` for Apple Silicon.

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

Tauri updater 2.14.1 uses filesystem renames between the installation and its
temporary directory on macOS. A different-volume `TMPDIR` produces a
cross-device error; this was reproduced during the release audit. Test the
installation volume and temporary directory together. External-volume
updates require resolving this upstream limitation before claiming support.

Local checks are the development gate. The workflow creates drafts only;
production notarization, clean-machine installation, public source access,
and a public updater check must all pass before a draft is published.
