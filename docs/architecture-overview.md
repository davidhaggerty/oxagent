# How OxAgent is built

[← OxAgent README](../README.md)

OxAgent Desktop starts and watches a local server called the **gateway**. The
server handles sign-in credentials and connects the desktop, browser, and CLI
to the same Rust application. The desktop shell also provides native file
pickers and terminal sessions. The browser uses the same interface but doesn't
have those native integrations.

**OxLoop** runs the agent: it prepares the conversation, calls the model, and
runs allowed tools in the project folder. **OxMark** runs and scores benchmark
tasks using the same agent. Grug Swarm hands work to other agent threads;
Consult lets a smaller model ask a larger one for advice.

Conversations, run history, provider profiles, and benchmark results are stored
in a local SQLite database. Provider keys live separately. The CLI usually
sends benchmark runs to the gateway; `benchmark run --in-process` runs them
inside the CLI process instead.

For implementation details, see the [runtime contracts](runtime-contracts.md)
and [gateway routes](gateway-routes.md). The gateway serves the bundled clients;
it is not a supported third-party API.

The decisions behind this shape, with dates and the alternatives that lost, are
in the [architecture decision record](architecture-decision-record.md). The
model-facing instruction files are Markdown assets, catalogued in
[prompt assets](hardcoded-prompts.md).
