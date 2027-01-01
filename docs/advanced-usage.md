# Advanced usage

[← OxAgent README](../README.md) · [CLI guide](cli.md) · [Grug Swarm](grug-swarm.md)

## Privacy and access

OxAgent stores chats, provider profiles, and benchmark results on your machine.
Hosted models receive the prompts and relevant files you send; local servers
keep model traffic on your machine when their endpoint is local. Tools with
network permission can still make requests. OxAgent has no built-in telemetry.
Optional browser push uses your browser's push service to deliver encrypted
notifications; those messages can include an approval's command preview or a
run error.

### Sandboxing

Enter **Plan** mode with `/plan`. While it is active, the agent can investigate but not edit. Outside Plan, tool
access depends on the session's permissions. Read prompts before approving
writes, unfamiliar commands, or network access.

These are platform-specific sandbox behaviors, not a list of supported desktop
platforms. See [desktop platform status](../README.md#platform-support).

- **macOS:** Apple's Seatbelt limits shell commands to allowed paths.
- **Linux:** OxAgent uses bubblewrap or falls back to Landlock. If neither
  can enforce the restriction, the command is refused.
- **Windows:** Commands run on the host without an equivalent filesystem
  sandbox. Command policies, approvals, and Plan mode still apply.

### Full Access

**Full Access…** is in the thread menu. It lets commands run directly on your
machine without the normal sandbox, with host access that can include Git and
SSH credentials. It also relaxes approval prompts. It does not remove Plan's
read-only restriction, server authentication, or workspace path checks. Review
these trade-offs before turning it on. Clear it from the thread menu when no
longer needed. On the CLI, `oxagent agent --full-access` enables it and prints
how to clear it. In desktop **Settings → Advanced**, **New threads start in
Full Access** changes the default only for new desktop threads.

See [the security policy](../SECURITY.md) and the [runtime contracts](runtime-contracts.md)
for exact boundaries.

## Pairing and network access

**Experimental.** The browser companion is for your own trusted devices on a
trusted local network or private VPN. Don't expose the gateway to the public
internet. OxAgent doesn't provide a tunnel or relay. Pairing limits who can
connect, but a paired browser can read your sessions and send messages; it
isn't an isolated guest account. It can respond to an individual approval
request, but can't grant standing approval privileges or manage pairing.
Integrated terminals and native file pickers are desktop features.

1. Open **Settings → Basic → Pair a Device**. Select **Start Broadcasting** if
   the gateway isn't already reachable. Broadcasting makes the gateway
   reachable over the network; it does not arm pairing.
2. Use an HTTPS address. Broadcasting enables HTTPS by default unless you
   previously turned it off; use **Turn on HTTPS** to re-enable it. The built-in
   certificate is self-signed: your browser must trust it separately. The QR
   fingerprint doesn't make a normal browser trust the certificate. Don't
   bypass an unexpected certificate warning. On plain HTTP, a network observer
   can read the pairing claim, credentials, and session traffic; the gateway
   warns about a non-loopback bind without built-in TLS but does not block it.
3. Opening the sheet does not arm pairing. Select **Arm Pairing** when your
   phone is ready, then scan the QR privately within **two minutes**. The code is single-use and is not the desktop's master
   token. Anyone who gets the unused code and can reach the gateway can claim
   it first. Canceling or closing the sheet disarms the code when the gateway
   is reachable; it doesn't revoke an already paired device.

The phone's credential is stored in its browser. Use **Kick** in the device
list if a phone is lost or you no longer trust its browser. A successful new
pairing replaces the previous device, and a paired credential expires after
**90 days** even if the device is still in use. **Rotate Master Token…** rotates the
master token, not the phone's credential. Use **Stop Broadcasting** to return
the gateway to local-only access (this restarts the gateway); that disconnects
the phone but doesn't revoke its credential. If a phone is lost or its credential may have leaked, stop
broadcasting and kick the device before turning broadcasting on again. Stop any
proxy or tunnel you set up separately; the desktop toggle does not control it.
Revoking access cannot take back data already viewed or copied.

By default the browser shell is served only while a code is armed or an
unexpired, unrevoked device remains paired. That controls when the browser
interface is served, not whether the gateway is reachable over the network or
whether API requests are authorized.

## Configuration

For everyday setup, use **Settings → Providers…** on desktop or
`oxagent onboard` in a terminal. A local model server must already be running.
One provider connection can share its address and key across several model
profiles. OxAgent stores those profiles locally; API keys are separate.
The desktop **Persona** card sets a default voice across models and threads;
choose **Edit personas…** to create your own. Personal personas live under
`~/.oxagent/personas/` and aren't part of your project's Git history.

The [config reference](config-reference.md) documents every setting and default;
[`oxagent.toml`](../oxagent.toml) is the compact working example, and OxAgent
does not load that repository file automatically. `-c <path>` selects
an alternate profile for CLI use. Typical config locations:

| OS | Config file |
|---|---|
| macOS | `~/Library/Application Support/oxagent/config.toml` |
| Linux | `~/.config/oxagent/config.toml` |
| Windows | `%APPDATA%\oxagent\config.toml` |

The desktop stores new keys in its local secrets store. An advanced profile's
`api_key_ref` points to a stored key (`file:`), an environment variable (`env:`),
or an opt-in system keychain (`keyring:`); it isn't the key itself. See the
[key storage guide](api-key-security-review.md) and [feature controls](feature-flags.md).
`oxagent config check` checks the selected profile; `oxagent config migrate --dry-run`
previews adjustments without writing them.

### Model roles and Auto

Pick the model directly for a thread if you know what you want. **Auto** asks
OxAgent to pick for the next turn; it keeps that choice for subsequent turns
until you re-arm Auto or pick another model. The router can use a local rule
or ask a model to choose; see `[brain_router]` in the [settings reference](config-reference.md).
For worker selection and permissions, see [Grug Swarm](grug-swarm.md).

### Consult

A worker-role model can ask a lead-role model for advice using **Consult** when
both roles are configured and Consult is enabled. Consult is off by default;
turn it on with `[consult] enabled = true` or Settings → Advanced → Consult. The larger model investigates
in the same workspace and returns its answer to the smaller model; there is no
separate patch to apply. The answering model is read-only by default. The
default limits are 24 iterations and 600 seconds per consultation, and eight
consultations per outer turn. See `[consult]` in the [settings reference](config-reference.md).

## Audio

Attach a clip in the composer with the attach button, a file paste, or a drag
and drop, then ask about it: the sound goes to the model as audio, not as a
transcript. Ask for what you want plainly — "transcribe this", "is the tail
clipped", "does this sound muddy". A model offered a way out ("or say nothing if
there's no speech") tends to take it, so give it a job rather than an option.

- **WAV and MP3 are the two containers that reach a model.** Other audio (M4A,
  AAC, FLAC, OGG, Opus, WebM) attaches and plays in the Files panel, then is
  refused at send with the conversion it needs (`ffmpeg -i in.ogg out.mp3`).
  One clip may be up to 10 MiB.
- **The model has to accept audio.** A text-only model that rejects the part
  produces an operator-visible note and the run retries without audio (images
  stay intact), so the thread is not lost; that run cannot actually hear the
  clip. Pick an audio-capable model for that thread, then attach the clip again
  or ask it to call `listen_audio` again — audio parts are not persisted across
  runs. A model switch applies to the next run.
- **Audio is billed by the clip.** A one-second mono clip is a few hundred
  tokens; a minute of CD-quality WAV is several thousand, so trim or compress
  long files first.

An agent can also reach for a clip itself (`listen_audio`), which is what lets
one turn render audio and judge it. The wire shape, the caps, and the two
accepted containers are in the [runtime contracts](runtime-contracts.md).

## Agent Skills

Skills are reusable instructions that the model can load when a task calls for
one. Use **Skills** on desktop or `oxagent skills list` on the command line.
`/create-skill <name>` makes a starter file; add a description after the name
to ask the model to draft the instructions. Project skills are Markdown
packages under `.agents/skills/`. Benchmark tasks can limit which ones a model
may use.

## External tools (MCP)

Use **Settings → Advanced → MCP Servers…** to view or enable configured
servers. Enable only servers you trust: their tools can receive information the
agent sends them.
The CLI's `oxagent mcp list` shows connection status. Local servers use a command
and arguments; remote servers use a streamable HTTP URL. The `[mcp]` section in
the [settings reference](config-reference.md#mcp) documents the connection fields.
Servers marked as making changes ask for approval under interactive policies.
Scored benchmark runs disable MCP.

## Built-in templates

Open **Bench** for built-in suites or use `oxagent benchmark authoring` to see
what the installed build supports. To make your own, describe it in the
benchmark-mode chat from **New Benchmark** — the agent drafts the suite for you
to review — or open the editor with **Build by hand** to write the exact task
fields yourself.

| Template | Tasks | What it tests |
|---|---:|---|
| `oxmark-14` | 14 | Short reasoning and Python coding tasks |
| `long-horizon-agentic` | 1 | A larger task in a sample repository; see the [task guide](long-horizon-agentic-benchmark.md) |
| `jade-pagoda-garden` | 1 | Building an interactive garden, judged by a person |
| `clockwork-cascade` | 1 | Building an animated Three.js marble machine; see the [task guide](clockwork-cascade-benchmark.md) |
| `abyssal-bloom` | 1 | Building a living, explorable Three.js reef; see the [task guide](abyssal-bloom-benchmark.md) |
| `harmonic-wonderland` | 1 | Building an original musical game with WASD exploration around a character the model authors itself; see the [task guide](harmonic-wonderland-benchmark.md) |

New suites shipped by a later build are installed into an existing profile on
the next gateway start. A suite you delete stays deleted; the installer records
that this profile has already seen that template id.

Each run keeps a copy of its suite definition and works in separate task
folders. One sample per task and model is the default. Repeated samples give a
majority-vote summary and help show how much scores vary. Look at the scorecard
and the **Flight Recorder** to understand individual failures. Interrupted
runs can resume unfinished work. Supported tools and scoring rules are listed
by `oxagent benchmark authoring`; `allowed_tools` controls what a task exposes
and `harness_features` enables task-specific delegation or routing tools.

In **Bench → Recent runs**, open a run's **Scorecard** for wall time, total
tool calls, and token totals. Expand a task for execution time, start delay,
iterations, tool calls, input/output tokens, and cache usage (hit, miss, and
write) when recorded. Decode speed uses only calls with measured generation time
and counted tokens; it excludes queue and tool time. If timing covers only
some calls, the scorecard shows that coverage. For repeated samples, start
delay and decode speed describe the execution linked to the task receipt.

OxAgent reports **tokens, cache, and time, never dollars**. The gateway still
resolves a list-price estimate internally, but a list price is not a bill —
peak-hour tiers, cache-write premiums, plan quotas and free models all move the
real number — so no surface in the app (transcript usage line, run drill-down,
Analytics, benchmark scorecard) prints a money figure. Use your provider's own
dashboard for spend.

Load editable suites from [`examples/`](../examples/) with
`oxagent benchmark create --file <path>`. Coding suites can run a program and
check its output. The garden showcase expects one interactive HTML file and
uses human review, not an automatic grade. On a run with generated pages, use
**Compare artifacts side by side** to inspect them together; open one in
**Canvas** for a closer look.

## Command approvals

Open **Settings → Advanced → Command approvals** to add or remove allow and
deny prefixes, one per line. For example, `cargo test` also matches
`cargo test -p tools`, but not `cargo test-other`. Both lists start empty.
Read-only commands admitted by the built-in policy can still run without a
prompt; test runners may be admitted but aren't preapproved.

**Approve & save prefix…** on a routine command approval adds that command
line to the profile allow list for new runs in every workspace on that profile.
Use **Allow in this thread** for a narrower grant. Denies take precedence even
in unattended mode. A prefix only matches the command invocation, not commands
inside scripts. Allows do not relax sandbox, network, or command-policy checks.
