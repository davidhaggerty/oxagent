#!/usr/bin/env node
// Minimal fake OpenAI-compatible provider for live validation: streams a short
// token-by-token completion over SSE (with delays so the client-side abort can
// land mid-stream), and answers /v1/models for catalog probing. Wire it into an
// isolated gateway's provider profile (base_url http://localhost:1234/v1) and
// the drills drive the REAL app end-to-end.
//
// Two modes, selected by the USER message content:
//   - default: a prose completion (the token stream drills wait for).
//   - a user message containing "approval": a `write` tool call — the agent
//     loop dispatches the tool, the approval broker opens a pending approval,
//     and the desktop renders the Approve/Deny floater (approval-floater.mjs).
//   - a user message containing "reasoning": streams `reasoning_content`
//     deltas first (a visible pure-reasoning phase), then the prose
//     completion — the reasoning-visibility drill / live gate.
//   - a user message containing "slow": a long, deliberately slow prose
//     stream (~10s) — the steering-under-load drill's mid-stream window for
//     Queue / Steer / Stop while the turn is visibly in flight.
//   - a user message containing "question please" / "questions please": a
// `question` tool call — the question
//     floater's answer surface.
//   - a user message containing "hang please": accept the request and go
//     SILENT (stream: headers + role delta, then nothing; non-stream: no
//     response at all) — the F1b timeout-contract fixture.
//   - a user message containing "failloop please": re-issues the SAME failing
//     `read` every turn until the OxLoop repeated-tool-failure nudge lands,
//     then stops and summarizes — the E2 spiral coverage (the loop's thrash
//     detector, bounded by the recovery route's nudge budget).
//   - a user message containing "shell please": a `process_exec` approval —
//     the shell-approval surface (Approve / Always allow / Deny) without
//     file-write semantics.
//   - a user message containing "error please": HTTP 500 with a verbatim
//     body — the durable "Model failed" card journey.
//   - a user message containing "links please": a prose completion carrying a
//     workspace-relative link and an absolute web link — the transcript-links
//     drill (a relative click opens the Explorer viewer, a web click opens the
//     link menu).
//   - a user message containing "ansi please": a real process_exec whose
//     stdout carries SGR bytes for every family the transcript's ANSI
//     emulation maps (16 fg + 16 bg + 5 attributes, plus a CR-progress line)
//     — the syntax-legibility loop's live-ANSI fixture; the cell must land
//     as `.tc-output.tc-ansi` with every family visibly inked.
//   - a user message containing "ansi wide please": the same exec with a
//     ~120 KB payload — deliberately past the loop's inline tool-result cap,
//     so the persisted row is the head+tail truncation view. The census's
//     truncation-seam leg reads it: marker text renders plain, head- and
//     tail-region inks survive the splice, and the payload ends in a
//     guaranteed-unterminated SGR sequence so the cut lands mid-escape and
//     no raw ESC byte may leak into the cell.
//   - a request whose SYSTEM prompt starts "You are a request router": the
//     Brain Router prompt engine's classification call, answered with a
//     valid JSON decision (first listed candidate) — without this every
//     fixture routing run silently degrades to the deterministic engine.
//
// Gotcha: match against the user messages only, never the whole prompt — the
// assembled system prompt mentions approval policy, so a whole-prompt
// substring check hijacks every prose drill into tool-call mode.
//
// Port: OXAGENT_PROVIDER_PORT (default 1234).
//
//   - a user message containing "plan mode": the plan-mode round-trip (see
//     the planStage beat table below — write rejection, plan prose, unlock).
//   - a user message containing "swarm please": the Grug Swarm round-trip.
//     Sequence-aware on the last NON-system message:
//       last=user -> a `swarm_spawn` tool call delegating ONE task whose text
//                    contains "patch note" — the child (a small brain, also
//                    this provider) hits the patch mode below and performs a
//                    real `workspace_patch` create in its worktree (the child
//                    tool surface allowlists workspace_patch, NOT `write` — a
//                    write call is silently ignored as undeclared, leaving no
//                    artifact). Run the swarm under the `unattended` approval
//                    policy so the child patch executes without a floater; the
//                    orchestrator then captures a durable artifact commit, so
//                    the artifact/diff/apply legs have real content.
//       last=tool -> the Big Brain's final prose (the wave summary came back).
//     A trigger containing "slow" ("swarm please delegate the slow note task")
//     delegates a "patch note slow" task — the child's final prose and the Big
//     Brain's wrap-up both stream on the slow cadence (~4s each), the mid-run
//     window the Stop leg exercises.
//   - a user message containing "swarm please crew": the run-view capture's
//     THREE-child wave. The planner delegates three READ-ONLY investigations
//     ("crew task alpha|beta|gamma: …"), each child takes one planned read
//     (README / docs glob / trail notes), and both the children's prose beat
//     and the planner's wrap-up are held ~12-15s so every card is live at once
//     (scripts/drills/swarm-run-view-shot.mjs).
//   - a user message containing "patch note": the swarm child's beat table.
//     Same sequence shape as approval mode but the tool call is
//     `workspace_patch` (op create) — the only mutation surface a child has:
//       last=user       -> a `workspace_patch` tool call (the real worktree
//                          write that becomes the captured artifact)
//       last=tool       -> prose final answer (the patch result came back)
//
//   - a user message containing "consult please": the consult reach-up. The//     Small Brain's beat table, sequence-aware on the last NON-system message:
//       last=user -> a `consult` tool call (the broker runs the Big-Brain
//                    child to completion on the consult-task template)
//       last=tool -> the Small Brain's final prose (the digest came back).
//     The Big-Brain child's own request carries the consult-task template
//     (its user text contains "consulting you for guidance", NOT the trigger)
//     and runs NON-streaming — it answers plain prose with no tool call so
//     the consult completes in one beat. The distinct answer text is what the
//     digest leads with (assertable in the transcript cell and the read API).
//
// Gotcha: clean up the token interval on RESPONSE close, not request close —
// Node fires the request's 'close' as soon as the small JSON body is read,
// which would truncate the stream after the first chunk.

import { createServer } from "node:http";

const PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const TOKENS = ["Hello", " from", " the", " fake", " provider", " —", " the", " stream", " is", " alive", "."];
// The transcript-links beat: a reply that carries the two link shapes a model
// actually writes — a workspace-relative link (opens in the Explorer viewer)
// and an absolute web link (opens the link menu). One token per markdown
// element, so the streamed and non-streamed joins are both valid markdown.
const LINK_TOKENS = [
  "The", "[README](README.md)", "is", "ready,", "the",
  "[checklist](docs/release.md#steps)", "is", "separate,", "and", "the",
  "[site](https://example.com/guide)", "is", "live.",
];

const server = createServer((req, res) => {
  const url = new URL(req.url, `http://${req.headers.host}`);
  console.log(`[fake-provider] ${req.method} ${url.pathname}${url.search}`);
  if (req.method === "GET" && url.pathname === "/v1/models") {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ object: "list", data: [{ id: "local-test", object: "model", owned_by: "fake" }] }));
    return;
  }
  if (!(req.method === "POST" && url.pathname === "/v1/chat/completions")) {
    res.writeHead(404);
    res.end("not found");
    return;
  }

  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    const parsed = JSON.parse(body || "{}");
    const stream = parsed.stream === true;
    // Prompt fidelity (C9): report a plausible prompt size — chars/4 of the
    // request this handler actually received — so the runner's anchor
    // projection tracks the raw estimate instead of clamping to 0 against a
    // 12-token lie. Handler-scoped: every usage path (stream terminal chunk,
    // tool-call chunk, non-stream) reports it.
    const promptEstimate = Math.max(12, Math.round(JSON.stringify(parsed.messages || []).length / 4));
    const userText = (parsed.messages || [])
      .filter((m) => m.role === "user")
      .map((m) => String(m.content || ""))
      .join(" ")
      .toLowerCase();
    // Cache-breakdown mode ("cache please", C13): report a realistic
    // provider breakdown — nested cached_tokens (60% of the prompt) plus
    // an OpenRouter-style write (10%); miss derives as prompt − cached.
    // The shapes are exactly what openai/usage.rs parses, so the desktop's
    // measured per-model cache regime is exercisable live.
    const cacheBreakdown = userText.includes("cache please")
      ? {
          prompt_tokens_details: { cached_tokens: Math.round(promptEstimate * 0.6) },
          cache_write_tokens: Math.max(1, Math.round(promptEstimate * 0.1)),
        }
      : {};
    // The NEWEST user message's text: what the operator last ASKED. Beats
    // that dispatch a tool are keyed on this, not the whole-history join —
    // history-wide matching made every turn after "approval please" re-emit
    // the write (the approval beat's ternary falls through to the write
    // fallback), parking the drill's turn 2 on a floater nobody clicks.
    const lastUserText = [...(parsed.messages || [])].reverse().find((m) => m.role === "user")?.content;
    const lastUser = String(Array.isArray(lastUserText) ? lastUserText.map((p) => p.text || "").join(" ") : lastUserText || "").toLowerCase();
    // Approval mode: `userText` contains "approval". SEQUENCE-AWARE (the R17
    // fixture repair): the last message's role picks the beat, so an approved
    // OR timed-out/denied run WRAPS UP instead of re-emitting the same write
    // forever (an abandoned approval run used to loop on the broker's 30-minute
    // timeout — one real run cycled 10 times over 5 hours):
    //   last=user       -> a `write` tool call (turn 1; the approval floater)
    //   last=tool       -> prose final answer (the write's result — approved,
    //                      denied, or timed-out — came back; the run completes)
    // The assembled request carries a trailing SYSTEM message after the user
    // turn (post-history briefs), so the sequence beat is the last NON-system
    // message — the literal last message would read "system" every turn.
    const lastRole = [...(parsed.messages || [])].reverse().find((m) => m.role !== "system")?.role;
    if (process.env.OXAGENT_PROVIDER_DEBUG) console.error(`[fake-provider] roles=[${(parsed.messages || []).map((m) => m.role).join(",")}] beat=${lastRole} stream=${stream}`);
    // Error mode (`error please`): fail the provider hard — HTTP 500 with a
    // verbatim body the UI surfaces on the durable "Model failed" card (the
    // E3 provider-error journey).
    if (userText.includes("error please")) {
      res.writeHead(500, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: { message: "fake provider exploded on purpose (E3 fixture)", type: "server_error", code: "internal_error" } }));
      return;
    }
    // Hang mode (`hang please`): accept the request and go SILENT — stream
    // requests get the SSE headers plus the role delta, then no further
    // bytes ever arrive; non-stream requests never get a response at all.
    // This drives the F1b timeout contract from the provider side: the
    // streaming byte-idle deadline (`timeout_seconds`) and the non-streaming
    // per-request total deadline must both fire instead of hanging the run.
    if (userText.includes("hang please") && lastRole === "user") {
      if (stream) {
        res.writeHead(200, {
          "Content-Type": "text/event-stream",
          "Cache-Control": "no-cache",
          Connection: "keep-alive",
        });
        res.write(`data: ${JSON.stringify({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: { role: "assistant", content: "" }, finish_reason: null }] })}\n\n`);
      }
      // Deliberately never end the response — the socket stays open.
      return;
    }
    // Brain Router classifier: the prompt engine's classification call is
    // recognizable by its system prompt ("You are a request router…"). It must
    // get back a valid JSON decision or EVERY fixture routing run silently
    // degrades to the deterministic engine (strategy badge + rationale never
    // exercise the real path). Answer with the first listed candidate.
    const routerPrompt = (parsed.messages || []).some(
      (m) => m.role === "system" && String(m.content || "").includes("You are a request router"),
    );
    if (routerPrompt) {
      const transcript = (parsed.messages || [])
        .filter((m) => m.role === "user")
        .map((m) => String(m.content || ""))
        .join("\n");
      const agent = /- ([A-Za-z0-9_-]+): /.exec(transcript)?.[1] || "local-test";
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({
        id: "chatcmpl-fake-router",
        object: "chat.completion",
        created: Math.floor(Date.now() / 1000),
        model: parsed.model || "local-test",
        choices: [{ index: 0, message: { role: "assistant", content: JSON.stringify({ agent, confidence: 0.92, rationale: "Fixture classification: picks the first listed brain." }) }, finish_reason: "stop" }],
        usage: { prompt_tokens: 48, completion_tokens: 18, total_tokens: 66 },
      }));
      return;
    }
    const toolCall = lastUser.includes("approval") && lastRole === "user";
    // Benchmark-draft mode (`draft please`): the mini composer's one-shot
    // authoring-draft call gets a canned scaffold-shaped benchmark JSON —
    // the benchmark-authoring drill's success-path fixture.
    if (lastUser.includes("draft please")) {
      const draft = {
        name: "Canned Draft Suite",
        description: "Fixture draft from the fake provider.",
        tasks: [
          {
            name: "canned_task",
            prompt: "Reply with exactly: CANNED",
            scoring_rule: "expected_contains",
            expected_text: "CANNED",
          },
          {
            name: "canned_verify",
            prompt: "Run the checks.",
            allowed_tools: ["process_exec"],
            verification_commands: ["uv run pytest -q"],
            scoring_rule: "requires_verification",
            command_policy: [{ executable: "uv", args_prefix: ["run"], workspace_access: "read_write", timeout_seconds: 300 }],
          },
        ],
      };
      const draftContent = JSON.stringify(draft);
      // The draft route calls the provider the streaming way, so the fixture
      // must answer in the shape the REQUEST asked for: a plain body for a
      // plain call, SSE chunks for a streamed one. Answering a streamed call
      // with a plain body left the client with no content, and the route
      // reported "the model returned no JSON object" — the authoring drill's
      // mini-composer step has been red on main since the call became
      // streaming.
      if (stream) {
        res.writeHead(200, {
          "Content-Type": "text/event-stream",
          "Cache-Control": "no-cache",
          Connection: "keep-alive",
        });
        const chunk = (payload) => res.write(`data: ${JSON.stringify(payload)}\n\n`);
        const base = { id: "chatcmpl-fake-draft", object: "chat.completion.chunk", created: Math.floor(Date.now() / 1000), model: parsed.model || "local-test" };
        chunk({ ...base, choices: [{ index: 0, delta: { role: "assistant", content: draftContent }, finish_reason: null }] });
        chunk({ ...base, choices: [{ index: 0, delta: {}, finish_reason: "stop" }] });
        chunk({ ...base, choices: [], usage: { prompt_tokens: 96, completion_tokens: 160, total_tokens: 256 } });
        res.write("data: [DONE]\n\n");
        res.end();
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({
        id: "chatcmpl-fake-draft",
        object: "chat.completion",
        created: Math.floor(Date.now() / 1000),
        model: parsed.model || "local-test",
        choices: [{ index: 0, message: { role: "assistant", content: draftContent }, finish_reason: "stop" }],
        usage: { prompt_tokens: 96, completion_tokens: 160, total_tokens: 256 },
      }));
      return;
    }
    // Syntax-census mode: a prose answer whose body carries fenced Swift and
    // JavaScript blocks — the syntax-highlighting drill's transcript fixture
    // (keyword/string/comment/interpolation tokens in both languages). One
    // line per token so the closing fence arrives mid-stream and the live
    // bubble renders the finished block while later tokens still stream.
    const syntaxMode = userText.includes("syntax please") && lastRole === "user";
    // Swift-patch mode ("swift patch" alongside "approval"): the same `write`
    // tool call, but targeting a .swift file — the syntax-census drill's
    // per-call-diff fixture, exercising the chip → Review "this call" path
    // with a language the diff renderer can highlight.
    const swiftPatch = userText.includes("swift patch") && lastRole === "user";
    const SWIFT_PATCH_CONTENT = "import Foundation\n\nstruct FogSpec {\n    let count = 42\n\n    // specks of color\n    func shade(_ t: Double) -> Double {\n        return t * 0.5\n    }\n}\n";
    const SWIFT_PATCH_TOOL = { id: "call_approval_1", type: "function", function: { name: "write", arguments: JSON.stringify({ path: "Census.swift", content: SWIFT_PATCH_CONTENT }) } };
    const reasoning = userText.includes("reasoning");
    // Plan mode: `userText` contains "plan mode". The round-trip is driven by
    // the LAST message's role (the assembled history grows one message per
    // turn, so the role sequence is deterministic):
    //   last=user       -> a `write` tool call (turn 1; in plan mode the
    //                      execute gate REJECTS it with "plan mode is active")
    //   last=tool       -> the plan prose (turn 2; the no-tool final answer
    //                      fires the plan-approval floater)
    //   last=assistant  -> a `write` tool call again (turn 3; AFTER the plan
    //                      approval the full surface is unlocked - this write
    //                      executes and lands on disk)
    //   last=tool       -> prose final answer (done)
    const planMode = userText.includes("plan mode");
    const planStage = (() => {
      if (!planMode) return null;
      if (!lastRole) return null;
      if (lastRole === "user") return 1;
      if (lastRole === "tool") return 2;
      return 3;
    })();
    // Swarm mode: the Big Brain's beat table (child runs see the delegated
    // task text, not the trigger, so they fall through to their own modes).
    // A trigger containing "slow" delegates a slow task so the child's final
    // prose streams ~4s (and the Big Brain's own wrap-up, whose user text
    // carries "slow" too) — the mid-run window the Stop drill needs.
    const grugToolCall = lastUser.includes("grug overview please") && lastRole === "user";
    const grugTool = { id: "call_grug_overview", type: "function", function: { name: "grug_agent", arguments: JSON.stringify({ prompt: "Inspect the fixture as a grug overview worker", access: "read_only", background: false }) } };
    const swarmMode = userText.includes("swarm please");
    const swarmToolCall = swarmMode && lastRole === "user";
    const swarmSlow = swarmMode && userText.includes("slow");
    const SWARM_SPAWN_ARGS = {
      tasks: [{
        task: swarmSlow
          ? "patch note slow: create the note file and report"
          : "patch note: create the note file and report",
        access: "workspace_write",
      }],
      wave_index: 1,
    };
    // Crew mode (`swarm please crew`): the run-view capture's three-child
    // wave (scripts/drills/swarm-run-view-shot.mjs). Three READ-ONLY
    // investigations in one wave, each taking exactly one planned tool call of
    // its own shape, so the run view renders three distinct live cards. The
    // children's prose beat and the planner's wrap-up are held below so every
    // card is live at the same instant — the state the capture exists to show.
    const crewMode = userText.includes("swarm please crew");
    const crewWrapHold = crewMode && lastRole === "tool";
    const CREW_CHILD_HOLD_MS = 15000;
    const CREW_PARENT_HOLD_MS = 12000;
    // The crew children's own completion line: a real summary of the read they
    // were given, so the card's live text reads as work instead of the
    // provider's generic prose.
    const CREW_CHILD_TOKENS = ["Read", " complete", ":", " the", " trail", " guide", " files", " check", " out", "."];
    const CREW_TASKS = [
      { task: "crew task alpha: read README.md and report the quick start", access: "read_only" },
      { task: "crew task beta: list the docs directory and note what is there", access: "read_only" },
      { task: "crew task gamma: read the trail notes and report the open questions", access: "read_only" },
    ];
    // Patch mode: the swarm child's beat table. `workspace_patch` — NOT
    // `write` — because the child tool allowlist (CHILD_BUILTIN_TOOLS in
    // crates/swarm/src/orchestrator.rs) carries workspace_patch/apply_patch
    // but not write/edit; an undeclared `write` is dropped with "Ignoring
    // undeclared tool call" and the run completes with NO artifact.
    const patchMode = userText.includes("patch note");
    const patchToolCall = patchMode && lastRole === "user";
    const patchArgs = { operations: [{ op: "create", path: "swarm-child-note.txt", content: "written by the swarm child\n" }] };
    // Crew child beat: a child keys on its OWN task text (the planner's
    // trigger never reaches it) and takes one planned read-only call, picked
    // by the task's noun so the three cards carry three different rows.
    const crewChild = userText.includes("crew task");
    const crewToolCall = crewChild && lastRole === "user";
    const crewTool = !crewToolCall ? null
      : userText.includes("crew task beta")
        ? { id: "call_crew_2", type: "function", function: { name: "glob", arguments: JSON.stringify({ pattern: "docs/*.md" }) } }
        : userText.includes("crew task gamma")
          ? { id: "call_crew_3", type: "function", function: { name: "read", arguments: JSON.stringify({ path: "docs/trail-notes.md" }) } }
          : { id: "call_crew_1", type: "function", function: { name: "read", arguments: JSON.stringify({ path: "README.md" }) } };
    // Consult mode (see the header beat table): the trigger rides the Small
    // Brain's user message; the Big-Brain child keys on the consult-task
    // template instead, so the two beats can never hijack each other.
    const consultMode = userText.includes("consult please");
    const consultToolCall = consultMode && lastRole === "user";
    const bigBrainConsult = userText.includes("consulting you for guidance");
    const CONSULT_TOOL = { id: "call_consult_1", type: "function", function: { name: "consult", arguments: JSON.stringify({ question: "should the retry loop use jittered exponential backoff?", context: "plain backoff spins on synchronized 429 bursts" }) } };
    const BIG_BRAIN_ANSWER = "Use jittered exponential backoff with a 30 second cap — plain backoff synchronizes the bursts.";
    // Question mode (`question please` single / `questions please` batch): a
    // `question` tool call so the desktop floater renders its answer surface
    // (input + option buttons). Beat-gated on the last non-system role like
    // approval mode, so a resolved question wraps up with prose instead of
    // re-asking forever.
    const questionSingle = userText.includes("question please") && lastRole === "user";
    const questionBatch = userText.includes("questions please") && lastRole === "user";
    const QUESTION_TOOL = questionBatch
      ? { id: "call_question_1", type: "function", function: { name: "question", arguments: JSON.stringify({ questions: [{ question: "First: keep the current draft?" }, { question: "Second: ship today?", options: ["yes", "no"] }] }) } }
      : { id: "call_question_1", type: "function", function: { name: "question", arguments: JSON.stringify({ question: "Which database should the service use?", options: ["PostgreSQL", "SQLite"] }) } };
    // Shell mode (`shell please`): a `process_exec` approval — the B-family
    // surface (command + Approve / Always allow / Deny) without the file-write
    // semantics approval mode exercises. "shell please run <cmd> [args...]"
    // parameterizes the command (release-readiness loop: the F8/F9
    // self-verification journeys script real `cargo test` / `git commit`
    // calls); bare "shell please" keeps the historical npm test shape.
    const shellApproval = userText.includes("shell please") && lastRole === "user";
    const shellRun = shellApproval ? (userText.match(/shell please run (\S+)\s*(.*)/) || null) : null;
    // Image mode (`view image please`): a `view_image` tool call naming a file
    // the drill seeded in the session workspace. The tool is a pure read (no
    // approval gate), so the run completes on its own and the transcript cell
    // carries the target chip the Files panel's viewer opens. Requires the
    // fixture's `agent.inline_images = true`. "view image please <path>"
    // parameterizes the target.
    // Single-shot: fire on the first beat, then answer in prose. Gated on the
    // call not already being in the request (the failLoop pattern) rather than
    // on `lastRole` alone — a repeated trigger burns the run's whole
    // inspection budget on the same read.
    const viewImageCalled = (parsed.messages || []).some(
      (m) => Array.isArray(m.tool_calls) && m.tool_calls.some((c) => c.function?.name === "view_image"),
    );
    const viewImage = userText.includes("view image please") && !viewImageCalled;
    const viewImagePath = (userText.match(/view image please (\S+)/) || [, "diagram.png"])[1];
    const VIEW_IMAGE_TOOL = {
      id: "call_view_image_1",
      type: "function",
      function: { name: "view_image", arguments: JSON.stringify({ path: viewImagePath }) },
    };
    const SHELL_TOOL = {
      id: "call_shell_1",
      type: "function",
      function: {
        name: "process_exec",
        arguments: JSON.stringify(shellRun
          ? { command: shellRun[1], args: shellRun[2].trim().split(/\s+/).filter(Boolean) }
          : { command: "npm", args: ["test"] }),
      },
    };
    // Failloop mode (`failloop please`): deliberately re-issues the SAME
    // failing `read` every turn so the OxLoop repeated-tool-failure tripwire
    // fires — the E2 spiral coverage the qa audit seeded. The wrap-up beat is
    // the recovery nudge itself: when the run's system messages carry the
    // oxloop-repeated-failure prompt text ("failed again with the same
    // underlying failure class"), the fixture obeys it — stops retrying and
    // summarizes, exactly as the nudge instructs.
    const failLoop = userText.includes("failloop please") && (lastRole === "user" || lastRole === "tool");
    const failLoopNudged = failLoop && (parsed.messages || []).some((m) => m.role === "system" && String(m.content ?? "").includes("failed again with the same underlying failure class"));
    const failLoopCall = failLoop && !failLoopNudged;
    const FAILLOOP_TOOL = { id: "call_failloop_1", type: "function", function: { name: "read", arguments: JSON.stringify({ path: "missing-target.txt" }) } };
    const FAILLOOP_TOKENS = ["Stopped", " retrying", ":", " the", " same", " read", " kept", " failing", ",", " so", " here", " is", " the", " summary", "."];
    // Run-cost mode ("cost please", the ux-analytics run-cost drill): a run
    // whose FIRST provider call reports NO usage at all — the shape real
    // OpenAI-compatible providers have when the terminal usage chunk never
    // arrives — so the run's rate covers only the calls that did report
    // usage, and the run-cost line must NAME that cohort ("1 of 2 calls
    // measured") instead of reading as the run's whole speed.
    //   last=user  -> a `glob` tool call (a free read, no approval) whose
    //                 response carries no usage chunk — the uncounted call
    //   last=tool  -> the prose completion, WITH usage — the counted call
    const costMode = userText.includes("cost please");
    const costToolCall = costMode && lastRole === "user";
    const COST_TOOL = { id: "call_cost_1", type: "function", function: { name: "glob", arguments: JSON.stringify({ pattern: "*.md" }) } };
    // The slow mode's longer stream replaces the default token list.
    const tokens = userText.includes("slow")
      ? ["Slow", " token", " one", ".", " Slow", " token", " two", ".", " Slow", " token", " three", ".", " Slow", " token", " four", ".", " Slow", " token", " five", ".", " Slow", " token", " six", ".", " Slow", " token", " seven", ".", " Slow", " token", " eight", ".", " Slow", " token", " nine", ".", " Slow", " token", " ten", "."]
      : crewChild ? CREW_CHILD_TOKENS : userText.includes("links please") ? LINK_TOKENS : TOKENS;
    const interval = userText.includes("grug overview worker") ? 1500 : userText.includes("slow") ? 400 : 250;
    res.writeHead(200, {
      "Content-Type": "text/event-stream",
      "Cache-Control": "no-cache",
      Connection: "keep-alive",
    });
    const planToolCall = planStage === 1 || planStage === 3;
    const planText = "Here is my proposal: ......";
    // Plan-mode stage-2 prose: a multi-line plan, as a real plan-presenting
    // answer renders it. The desktop's plan-approval floater distinguishes
    // plan ENTRY (short single-line rationale) from plan EXIT (the full plan)
    // by shape — a one-line plan read as an entry request and the floater
    // offered "Allow plan mode" instead of "Approve plan".
    const PLAN_PROSE = "Here is my plan:\n- step one: read the failing test\n- step two: fix the handler\n- step three: run the suite.";
    const swarmTool = { id: "call_swarm_1", type: "function", function: { name: "swarm_spawn", arguments: JSON.stringify(crewMode ? { tasks: CREW_TASKS, wave_index: 1 } : SWARM_SPAWN_ARGS) } };
    // MCP fixture beat: "mcp please" dispatches the
    // fixture server's tool through the real MCP client — the row must land
    // as mcp__drill__ping (server "drill", tool "ping": no shared-`_`
    // segments, so no dedup applies).
    // The same-turn guard scans only messages AFTER the newest user message
    //: a history-wide scan let an ORPHANED mcp call from an earlier
    // run — the stopped-orphan drill's killed run — suppress every later
    // turn's dispatch.
    const lastUserIdx = (parsed.messages || []).map((m) => m.role).lastIndexOf("user");
    const mcpCalled = (parsed.messages || [])
      .slice(lastUserIdx + 1)
      .some((m) => Array.isArray(m.tool_calls) && m.tool_calls.some((c) => c.function?.name === "mcp__drill__ping"));
    // Dispatch keys on the NEWEST user message: a
    // history-wide match made every turn after an MCP beat re-dispatch the
    // ping instead of the beat the operator actually asked for.
    // Truncation beat: "truncate please" runs a
    // real process_exec whose output (~600 KB) blows past the wire cap — the
    // gateway head+tail truncates, spools the full text, and the transcript
    // row carries the bridge marker the notice parses. The sentinel sits in
    // the OMITTED middle: only a spool load can surface it.
    const truncRequested = lastUser.includes("truncate please") && lastRole === "user";
    // process_exec splits the command line on whitespace ONLY (no quote
    // grouping — process.rs normalize_exec_params), so the script rides
    // base64: the -e argument is one space-free token.
    const truncScript = "var s=[];for(var i=0;i<70000;i++)s.push('line '+i);s[35000]='ox-spool-middle-sentinel';console.log(s.join(String.fromCharCode(10)))";
    const truncCommand = `node -e eval(Buffer.from('${Buffer.from(truncScript).toString("base64")}','base64').toString())`;
    const TRUNC_TOOL = {
      id: `call_trunc_${(globalThis.__oxTruncSeq = (globalThis.__oxTruncSeq || 0) + 1)}`,
      type: "function",
      function: {
        name: "process_exec",
        arguments: JSON.stringify({ command: truncCommand }),
      },
    };
    // ANSI mode (`ansi please`): a real process_exec whose stdout carries SGR
    // bytes for every family the transcript's ANSI emulation maps (16 fg +
    // 16 bg + 5 attributes — the SGR_CLASSES table in src/lib/ansi.js). The
    // syntax-legibility loop's live-ANSI fixture: the cell must land as
    // `.tc-output.tc-ansi` with one span per family, each visibly inked (the
    // #1620 defect — unpainted bright backgrounds — reads as plain ink on
    // exactly this surface). Marker text per family ("fg30", "bg107") lets
    // the probe assert the text survived the SGR pass; the trailing CR line
    // exercises normalizeCr's progress overwrite in the same payload.
    const ansiRequested = lastUser.includes("ansi please") && lastRole === "user";
    // Wide ANSI (`ansi wide please`): the truncation-seam fixture — same
    // exec shape, payload sized to blow the loop's inline tool-result cap
    // so the persisted row is the head+tail splice. Construction notes:
    //   - `◆headshot` is the payload's first line — always inside the head
    //     window; `◆tailshot` opens a bg paint that never resets, sitting in
    //     the tail window.
    //   - The payload's final bytes are a deliberately unterminated CSI
    //     (`ESC [ 3 8 ; 5`, no final byte) — the tail window ALWAYS ends
    //     mid-sequence, so the emulation's drop path runs on every read.
    const ansiWideRequested = lastUser.includes("ansi wide please") && lastRole === "user";
    const WIDE_ANSI_SCRIPT = [
      "const E=String.fromCharCode(27)",
      "const cols=[31,32,33,34,35,36,91,94]",
      "let out=E+'[31m◆headshot'+E+'[0m\\n'",
      "for(let i=0;i<1200;i++)out+=E+'['+cols[i%8]+'mline-'+i+' '+'·'.repeat(80)+E+'[0m\\n'",
      "out+=E+'[44m◆tailshot'",
      "process.stdout.write(out+E+'[38;5')",
    ].join(";");
    const wideAnsiCommand = `node -e eval(Buffer.from('${Buffer.from(WIDE_ANSI_SCRIPT).toString("base64")}','base64').toString())`;
    const WIDE_ANSI_TOOL = {
      id: `call_ansiwide_${(globalThis.__oxAnsiWideSeq = (globalThis.__oxAnsiWideSeq || 0) + 1)}`,
      type: "function",
      function: { name: "process_exec", arguments: JSON.stringify({ command: wideAnsiCommand }) },
    };
    const ANSI_SCRIPT = [
      "const E=String.fromCharCode(27)",
      "for(const c of [30,31,32,33,34,35,36,37,90,91,92,93,94,95,96,97])console.log(E+'['+c+'m◆fg'+c+E+'[0m')",
      "for(const c of [40,41,42,43,44,45,46,47,100,101,102,103,104,105,106,107])console.log(E+'['+c+'m◆bg'+c+E+'[0m')",
      "for(const c of [1,2,3,4,7])console.log(E+'['+c+'m◆at'+c+E+'[0m')",
      "process.stdout.write('painting '+E+'[37mnow'+E+'[0m100%\\r'+E+'[Kdone\\n')",
    ].join(";");
    const ansiCommand = `node -e eval(Buffer.from('${Buffer.from(ANSI_SCRIPT).toString("base64")}','base64').toString())`;
    const ANSI_TOOL = {
      id: `call_ansi_${(globalThis.__oxAnsiSeq = (globalThis.__oxAnsiSeq || 0) + 1)}`,
      type: "function",
      function: { name: "process_exec", arguments: JSON.stringify({ command: ansiCommand }) },
    };
    const mcpRequested = lastUser.includes("mcp please") && !mcpCalled;
    // Unique id per dispatch: a reused id let an earlier turn's
    // result pair with a later call — a second "mcp please" turn's row
    // inherited the first turn's pong (real providers mint unique ids).
    const mcpCallId = `call_mcp_${(globalThis.__oxMcpSeq = (globalThis.__oxMcpSeq || 0) + 1)}`;
    const MCP_TOOL = {
      id: mcpCallId,
      type: "function",
      // "mcp please slow" holds the call in flight 2.5s (the fixture sleeps
      // on delay_ms) so drills can sample the RUNNING row mid-call.
      function: { name: "mcp__drill__ping", arguments: JSON.stringify(userText.includes("slow") ? { delay_ms: 2500 } : {}) },
    };
    const patchTool = (id) => ({ id, type: "function", function: { name: "workspace_patch", arguments: JSON.stringify(patchArgs) } });
    const anyToolCall = toolCall || planToolCall || grugToolCall || swarmToolCall || crewToolCall || patchToolCall || consultToolCall || questionSingle || questionBatch || shellApproval || viewImage || failLoopCall || truncRequested || ansiRequested || ansiWideRequested || mcpRequested || costToolCall;
    if (!stream) {
      const message = anyToolCall
        ? { role: "assistant", content: null, tool_calls: [grugToolCall ? grugTool : swarmToolCall ? swarmTool : crewToolCall ? crewTool : patchToolCall ? patchTool("call_patch_1") : consultToolCall ? CONSULT_TOOL : questionSingle || questionBatch ? QUESTION_TOOL : shellApproval ? SHELL_TOOL : viewImage ? VIEW_IMAGE_TOOL : failLoopCall ? FAILLOOP_TOOL : truncRequested ? TRUNC_TOOL : ansiWideRequested ? WIDE_ANSI_TOOL : ansiRequested ? ANSI_TOOL : mcpRequested ? MCP_TOOL : swiftPatch ? SWIFT_PATCH_TOOL : costToolCall ? COST_TOOL : { id: "call_approval_1", type: "function", function: { name: "write", arguments: JSON.stringify({ path: "approval-drill.txt", content: "drill" }) } }] }
        : { role: "assistant", content: failLoopNudged ? FAILLOOP_TOKENS.join("") : planStage ? PLAN_PROSE : (bigBrainConsult ? BIG_BRAIN_ANSWER : (swarmMode ? "Swarm wave complete — the child's findings are integrated." : tokens.join(" "))), reasoning_content: reasoning ? "Let me think through this step by step." : undefined };
      const respond = () => res.end(JSON.stringify({
        id: "chatcmpl-fake",
        object: "chat.completion",
        created: Math.floor(Date.now() / 1000),
        model: parsed.model || "local-test",
        choices: [{ index: 0, message, finish_reason: anyToolCall ? "tool_calls" : "stop" }],
        usage: costToolCall ? undefined : { prompt_tokens: promptEstimate, completion_tokens: tokens.length, total_tokens: promptEstimate + tokens.length, ...cacheBreakdown },
      }));
      // Reasoning-mode non-stream delay: Auto (router) runs use the non-streaming
      // turn path, so this keeps the run observable (the live bubble shows the
      // thinking state) for the Auto-mode live gate. Slow-mode delay: swarm
      // children and the swarm Big Brain also run non-streaming — an instant
      // response made every "slow" swarm finish in <300ms, so the mid-run Stop
      // window never existed. 8s gives the Stop leg a stable in-flight run.
      if (userText.includes("benchmark-authoring slow")) setTimeout(respond, 5000);
      else if (reasoning) setTimeout(respond, 2500);
      // Scope the non-stream slow delay to the delegated swarm task text
      // ("patch note slow: …"), NOT bare "slow": the router's classification
      // call embeds the user message, so a bare-"slow" match delayed the
      // classifier by 8s — the 202 (and router_run_id) landed long after the
      // drill's Stop click, turning stop-during-launch into a silent no-op.
      else if (userText.includes("patch note slow") || userText.includes("grug overview worker")) setTimeout(respond, 8000);
      // Crew holds: the children's prose beat and the planner's wrap-up both
      // wait, so a three-child wave renders every card live at once — the
      // run-view capture's frame — instead of settling in under a second.
      else if (crewChild && lastRole === "tool") setTimeout(respond, CREW_CHILD_HOLD_MS);
      else if (crewWrapHold) setTimeout(respond, CREW_PARENT_HOLD_MS);
      else respond();
      return;
    }
    const chunk = (payload) => res.write(`data: ${JSON.stringify(payload)}\n\n`);
    chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: { role: "assistant", content: "" }, finish_reason: null }] });
    if (anyToolCall) {
      // Tool-call completion: one delta carrying the call, then done. The
      // agent loop dispatches `write` -> pending approval -> desktop floater,
      // `swarm_spawn` -> the wave fan-out, `workspace_patch` -> the swarm
      // child's real worktree write, or `view_image` -> the vision turn the
      // transcript's image chip opens.
      const call = grugToolCall ? { index: 0, ...grugTool } : swarmToolCall ? swarmTool
        : crewToolCall ? { index: 0, ...crewTool }
        : patchToolCall ? { index: 0, ...patchTool("call_patch_1") }
        : consultToolCall ? { index: 0, ...CONSULT_TOOL }
        : questionSingle || questionBatch ? { index: 0, ...QUESTION_TOOL }
        : shellApproval ? { index: 0, ...SHELL_TOOL }
        : viewImage ? { index: 0, ...VIEW_IMAGE_TOOL }
        : failLoopCall ? { index: 0, ...FAILLOOP_TOOL }
        : truncRequested ? { index: 0, ...TRUNC_TOOL }
        : ansiWideRequested ? { index: 0, ...WIDE_ANSI_TOOL }
        : ansiRequested ? { index: 0, ...ANSI_TOOL }
        : mcpRequested ? { index: 0, ...MCP_TOOL }
        : swiftPatch ? { index: 0, ...SWIFT_PATCH_TOOL }
        : costToolCall ? { index: 0, ...COST_TOOL }
        : { index: 0, id: "call_approval_1", type: "function", function: { name: "write", arguments: JSON.stringify({ path: "approval-drill.txt", content: "drill" }) } };
      setTimeout(() => {
        chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: { tool_calls: [call] }, finish_reason: null }] });
        chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] });
        // Terminal usage chunk — same accounting contract as the prose
        // stream's (C8). The run-cost fixture's first call omits it: a
        // provider that never sends the terminal usage chunk is exactly the
        // shape the run-cost line's coverage clause exists for.
        if (!costToolCall) {
          chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [], usage: { prompt_tokens: promptEstimate, completion_tokens: tokens.length, total_tokens: promptEstimate + tokens.length } });
        }
        res.write("data: [DONE]\n\n");
        res.end();
      }, 400);
      return;
    }
    // Reasoning mode: emit `reasoning_content` deltas first (a visible
    // pure-reasoning phase, ~300ms/token), then fall through to the prose
    // completion so the trace visibly folds when the answer starts.
    let i = 0;
    let r = 0;
    const REASONING_TOKENS = ["Let", " me", " think", " through", " this", " step", " by", " step", "."];
    const planChunks = ["Here", " is", " my", " plan:\n", "- step one:", " read", " the", " failing", " test\n", "- step two:", " fix", " the", " handler\n", "- step three:", " run", " the", " suite."];
    // The over-cap bash fence: ~22k chars, past the highlight tier cap — the
    // syntax-census drill's tier-2 fixture. The live bubble and the persisted
    // row must render it identically (highlighted prefix + boundary marker +
    // plain tail), and the transcript legs pin that handoff.
    const BIG_BASH_LINES = Array.from(
      { length: 460 },
      (_, i) => `echo "step ${i} status=$(printf 'ok%06d' ${i})"`,
    );
    const BIG_BASH_CHUNKS = [];
    for (let i = 0; i < BIG_BASH_LINES.length; i += 46) {
      BIG_BASH_CHUNKS.push(`${BIG_BASH_LINES.slice(i, i + 46).join("\n")}\n`);
    }
    const SYNTAX_TOKENS = [
      "Here", " is", " a", " fence", " far", " past", " the", " highlight", " cap", " first", " —", " watch", " it", " tier", ":\n\n",
      "```bash\n",
      ...BIG_BASH_CHUNKS,
      "```\n\n",
      // Plenty of tail tokens AFTER the capped fence: the capped-and-complete
      // state has to stay observable for seconds while the stream continues,
      // or the census cannot prove the live capture was mid-run.
      "Now", " Swift", " and", " JavaScript", " side", " by", " side.\n\n",
      "```swift\n", "import", " Foundation\n\n", "struct", " Greeter", " {\n",
      "    let", " target", ": String\n\n", "    //", " greet", " the", " operator", " by", " name\n",
      "    func", " render", "() ->", " String", " {\n",
      "        return", " \"Hello", ", \\(", "target", ")!\"\n",
      "    }\n", "}\n\n", "let", " greeter", " = Greeter", "(target", ": ", "\"world\"", ")\n",
      "print", "(greeter", ".render", "())\n", "```\n\n",
      "And", " the", " JavaScript", " twin:\n\n",
      "```javascript\n", "export function", " greet", "(target", ") {\n",
      "  //", " greet", " the", " operator", " by", " name\n",
      "  const", " count", " = ", "42;\n",
      "  return", " `Hello", ", ${", "target", "}! (${", "count", "})`;\n",
      "}\n", "```\n\n",
      "That", " is", " the", " whole", " tour.\n",
    ];
    const emitTokens = planStage ? planChunks : failLoopNudged ? FAILLOOP_TOKENS : syntaxMode ? SYNTAX_TOKENS : tokens;
    const startContent = () => {
      const timer = setInterval(() => {
        if (i >= emitTokens.length) {
          clearInterval(timer);
          chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] });
          // Terminal usage chunk (the `stream_options.include_usage` shape
          // the client's SSE parser reads): streamed runs get the same real
          // token accounting non-stream ones already carried (C8).
          const completion = emitTokens.length + (reasoning ? REASONING_TOKENS.length : 0);
          chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [], usage: { prompt_tokens: promptEstimate, completion_tokens: completion, total_tokens: promptEstimate + completion, ...cacheBreakdown } });
          res.write("data: [DONE]\n\n");
          res.end();
          return;
        }
        chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: { content: emitTokens[i] }, finish_reason: null }] });
        i += 1;
      }, interval);
      res.on("close", () => clearInterval(timer));
    };
    if (reasoning) {
      const rTimer = setInterval(() => {
        if (r >= REASONING_TOKENS.length) {
          clearInterval(rTimer);
          startContent();
          return;
        }
        chunk({ id: "chatcmpl-fake", object: "chat.completion.chunk", created: 1, model: parsed.model || "local-test", choices: [{ index: 0, delta: { reasoning_content: REASONING_TOKENS[r] }, finish_reason: null }] });
        r += 1;
      }, 300);
      res.on("close", () => clearInterval(rTimer));
    } else if (crewChild) {
      // The child's own completion waits too: at capture time every card is
      // mid-run, its tool row settled and its turn still open.
      setTimeout(startContent, CREW_CHILD_HOLD_MS);
    } else if (crewWrapHold) {
      // The streamed planner wrap-up takes the same hold as its non-stream
      // twin: the parent's live turn stays the run view's right-hand column
      // while the children work.
      setTimeout(startContent, CREW_PARENT_HOLD_MS);
    } else {
      startContent();
    }
  });
  req.on("error", () => {});
});

server.listen(PORT, "127.0.0.1", () => console.log(`fake provider on ${PORT}`));
