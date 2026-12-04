# Changelog

Notable user-facing changes to OxAgent are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). OxAgent uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); before 1.0, minor
releases may include breaking changes.

## [Unreleased]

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
