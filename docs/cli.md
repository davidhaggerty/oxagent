# CLI guide

[← OxAgent README](../README.md) · [Advanced usage](advanced-usage.md)

Use the `oxagent` command for terminal chats, scripts, and repeatable model tests.

`oxagent agent --full-access` still auto-runs ordinary approved work. It does not
supply one-time human consent for writes to persistent instructions or for gated
web requests. The unattended CLI declines those calls; use a session with an
interactive approval surface when you want to review them.

## Install and configure

From a source checkout, follow the [developer build steps](../CONTRIBUTING.md#building-from-source)
through `cargo build --locked --release -p oxagent`. Run `./target/release/oxagent --help`
from the repository root (`.exe` on Windows), or add `target/release` to your
PATH to use the commands below. `oxagent --version` prints the version and the
commit the binary was built from (`0.6.6 (a1b2c3d4e5f6)`) — the same build id
the gateway reports on `/api/v1/info`.

Run `oxagent onboard` to pick a provider and enter a key if needed. For a local
provider, start its model server first. `oxagent onboard --auto` selects the
default local LM Studio setup; it doesn't start LM Studio. If setup fails, run
`oxagent doctor`.

## Chat and work with sessions

```bash
oxagent agent -i
oxagent run --message "Inspect this project" --workspace /absolute/path
oxagent sessions list
oxagent sessions stop <session-id>
oxagent sessions swarm <session-id> "Check the tests and docs in parallel"
oxagent sessions swarm-board <session-id>
```

`stop` ends the active run without deleting its history. `sessions delete`
removes the thread and first asks any active run to stop; it refuses to delete
if the run doesn't settle. See the [Grug Swarm guide](grug-swarm.md) for worker
setup and permissions.

## Run a benchmark

With a configured provider and its local gateway running, try:

A run needs a stored definition: create a built-in suite once, then run it by
name.

```bash
oxagent benchmark create --template oxmark-14
oxagent benchmark run oxmark-14
oxagent benchmark runs
oxagent benchmark scorecard <run-id> --format markdown
```

A run carries one sample per task by default. A run without a reachable
provider can finish with every cell failing a provider error;
`oxagent doctor` diagnoses setup.

Use `benchmark create --template <name>` when you want an editable definition,
or `benchmark create --file <path>` to load one from disk. On `benchmark run`,
`--agent <profile>` selects a model, `--samples 5` repeats each task five
times, `--background` leaves the run with the gateway when the CLI exits, and
`--in-process` runs it inside the CLI instead.

See [templates and scoring](advanced-usage.md#built-in-templates). For external
Harbor task datasets, see [Pier benchmarks](#pier-benchmarks) below.

## Inspect runs and usage

```bash
oxagent analytics dashboard
oxagent analytics leaderboard
oxagent db rollup usage_by_model --format table
oxagent db query "SELECT benchmark_id, score FROM benchmark_runs ORDER BY score DESC LIMIT 5"
oxagent flight-recorder list --status failed
```

The desktop **Analytics** view also lets you explore results by model, suite,
or task. `db rollup` lists the built-in summaries; `db query` accepts a single
read-only query against local history. Use `oxagent db rollup session_overview`
for recent visible sessions and their latest runs, or
`oxagent db rollup diagnostics_schema` to check telemetry column names before
writing SQL. The same rollups are available to agents through `memory_query`.

## Gateway and automation

The desktop app manages its own gateway. Don't start a second one on the same
port. For a CLI-only setup, use `oxagent gateway start` (or `--background` to
leave it running), `oxagent gateway status`, and `oxagent gateway stop`.
`--parent-pid <pid>` ties a gateway you start to the lifetime of that process.

Many commands offer `--json` output. Use `-c <path>` for an alternate profile
or `--base-url` on gateway-backed commands to address a different gateway.
Those commands look for a token in `OXAGENT_GATEWAY_TOKEN`, then the profile's
explicit token, then the generated `gateway-token` file alongside it. Treat
these tokens as credentials. See [configuration](advanced-usage.md#configuration).

### Pier benchmarks

The Pier integration runs Harbor tasks in their official containers and uses
the harness verifier for scoring. It requires an external Pier checkout and a
profile with `[benchmark.pier]` configured. See the [settings reference](config-reference.md#benchmarkpier).

```bash
oxagent benchmark import-pier --dataset /path/to/harbor-tasks --id deep-swe
oxagent benchmark run deep-swe --agent pier:oxagent
```

The same suites can be launched from the desktop run wizard. Use
`oxagent --help` and each subcommand's `--help` for the full options.


### Move an existing provider catalog to SQLite-only settings

Existing profiles do not have to migrate to open the app. First open the profile
normally so the gateway can populate SQLite if needed. To remove the redundant
provider blocks, preview with `oxagent config migrate-providers --dry-run` (use
`-c` for a non-default profile). The preview does not change the config or
catalog. Stop the gateway and close other config writers before running
`oxagent config migrate-providers`. If the preview lists conflicts, the apply
refuses unless you explicitly pass `--keep-sqlite`. This preserves the currently
stored SQLite rows; it never silently re-imports or replaces them.

The command leaves boot settings in place and prints the path of a private
rollback copy. Keep the SQLite database and the rollback copy; do not delete
`config.toml`. A release predating this command cannot read the new marker, so
restoring the original config with all writers stopped is required to roll back
to an older binary. Run `oxagent config check` before starting the new binary;
it validates both the boot document and the SQLite catalog for migrated profiles.

## ChatGPT sign-in

Run `oxagent auth chatgpt login` and approve the sign-in in your browser. If ChatGPT rejects the one-time code with `invalid_grant`, the CLI opens one fresh attempt. Use the newest tab. Check the connection with `oxagent auth chatgpt status`. Signing out removes locally stored tokens and retains the verified registration for the next sign-in on this host.


To connect a second host with an existing OxAgent registration for the same
ChatGPT account and workspace, run `oxagent auth chatgpt status` on the
authorized host. On the new host, run `oxagent auth chatgpt login --client-id
<issued-client-id>` with the displayed `oaiapp_…` ID. The browser authorizes
fresh tokens for the destination host and retains its own host ID. Leave the
first host signed in and keep its tokens on that host.
