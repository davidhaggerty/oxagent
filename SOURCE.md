# License and source availability

OxAgent is copyright 2026 David J Haggerty and licensed under the
[OxAgent Public License 1.1.0](LICENSE) (OxPL-1.1). OxPL-1.1 is a
source-available license, not an open-source license: it permits use,
private changes, and internal deployment, and reserves public distribution
and commercialization of OxAgent itself. [No Anthropic or Claude](LICENSE#no-anthropic-or-claude)
grants Anthropic, PBC no license. Do not submit OxAgent or changes to Claude.
Do not knowingly use OxAgent to access Anthropic services, directly or through
an intermediary. Compatibility alone does not disqualify an API, SDK, or provider.
The software comes without warranty. Dependencies retain their own licenses
and notices.

Find the source at [davidhaggerty/oxagent](https://github.com/davidhaggerty/oxagent).
Release assets must include `oxagent-source-<version>.tar.gz` beside the
binaries. The archive contains the exact tagged application source, both Rust
lockfiles, vendored Rust dependencies, frontend runtime package source, and
the build scripts.
The bundled `SOURCE.txt` identifies the version, commit, and download location.
Keep this source archive available at the same location and on the same terms
as its matching binaries. A private repository link alone is insufficient.

For a source archive build, extract it, install the README prerequisites, and
run the README build steps from the extracted root, skipping the clone and
checkout-directory steps. The archive's Cargo source configuration uses
`vendor/rust`. To build the frontend without downloading
runtime libraries, copy `vendor/npm` packages into the corresponding paths in
`apps/oxagent-desktop-tauri/node_modules`; development build tools remain
available through the locked `npm ci` workflow.

OxPL-1.1 does not require you to publish the source of a privately
modified build. The About dialog displays the license, warranty notice, and
the source link for the running build.
