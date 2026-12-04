//! Slash commands for the session chat surface.
//!
//! The gateway message handlers (REST + SSE) and the CLI's in-process session
//! chat both call [`dispatch_slash_command`] before handing a message to the
//! agent loop, so a command never burns a model turn. Commands are thin
//! wrappers over existing session machinery — no new persistence:
//!
//! - `/goal <text>` — pin the session objective (the same `oxagent.objective`
//!   the agent's brief re-injects every turn). Objectives exist only when
//!   pinned: nothing seeds one from the conversation. Bare `/goal` prints the
//!   current objective; `/goal clear` removes it.
//! - `/plan [on|off]` — toggle per-session plan mode (read-only until the
//!   operator approves the agent's plan). Bare toggles.
//! - `/status` — read-only context report: estimated tokens vs the model's
//!   full window (auto-compact budget as the secondary fact), per-section
//!   breakdown, history shape, checkpoint, goal.
//! - `/compact` — operator-equivalent compaction: window the recent history,
//!   summarize the older prefix (configured strategy, preview fallback), and
//!   pin the checkpoint so the next run serves the compacted context.
//! - `/undo` — revert the last AI edit (; backed by the
//!   continuous pre-mutation checkpoints).
//! - `/init` — scaffold a starter AGENTS.md from the detected stack (Gemini
//!   CLI parity).
//! - `/model [name]` — switch the session's agent.
//! - `/benchmark-mode [on|off]` — toggle the benchmark-engineer system
//!   prompt on this session (the same per-session override the desktop's
//!   System Prompt… modal and `PATCH /sessions/:id/system-prompt` write).
//! - `/auto-pick-model-for-turn [off]` — arm one-shot Auto routing for the
//!   next message: the Brain Router picks the model, the turn runs on it,
//!   and the pick is pinned for the chat.
//! - `/clear` — clear the session transcript (goal, settings, and work state
//!   are kept).
//! - `/help` — list the commands.

use anyhow::Result;
use shared::types::{
    objective_is_locked, plan_mode_override, session_objective, AttachmentKind, CompactionCursor,
    ContextCheckpoint, Message, MessageAttachment, SESSION_COMPACTION_KEY,
};
use std::collections::HashSet;
use uuid::Uuid;

use crate::facade::OxAgentRuntime;

mod custom;

/// How a handled command's answer belongs in the transcript. Dispatch does not
/// persist; the host (`gateway`, `cli`) owns the rows, so the command states
/// its own voice instead of leaving the host to re-derive it from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashReceipt {
    /// An ordinary command answer: a chat reply, recorded as an assistant row
    /// and streamed like one.
    Chat,
    /// Dispatch already wrote the durable trace (a compaction's system row),
    /// so a reply row would double the receipt on reload.
    Recorded,
    /// The command's own effect is the acknowledgment — no reply row and no
    /// chat voice. A `/goal` set is the case: the operator's command line plus
    /// the loop's iteration mark already say what happened, and the receipt
    /// only repeated their own words back in the assistant's voice.
    Silent,
}

/// A command's reply text together with the voice it takes. `.into()`-style
/// conversion from `String` is the chat default, so a command arm states a
/// non-chat voice only where it means it.
#[derive(Debug)]
pub struct SlashReply {
    pub text: String,
    pub receipt: SlashReceipt,
}

impl SlashReply {
    fn chat(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            receipt: SlashReceipt::Chat,
        }
    }
}

impl From<String> for SlashReply {
    fn from(text: String) -> Self {
        Self::chat(text)
    }
}

impl From<&str> for SlashReply {
    fn from(text: &str) -> Self {
        Self::chat(text)
    }
}

/// Result of routing a chat message through the slash-command dispatcher.
#[derive(Debug)]
pub enum SlashDispatch {
    /// The text is not a command — run the agent loop normally.
    NotACommand,
    /// The text was a recognized command; `response` is the text to surface
    /// in place of an agent turn, and `receipt` says whether the host records
    /// it, streams it, or does neither.
    Handled {
        response: String,
        receipt: SlashReceipt,
    },
    /// The command was forwarded: the loop runs `message` as its own turn.
    ///
    /// `message` is what the model receives. `channel` is the harness channel
    /// that turn's transcript row persists under — a system note, so a
    /// loop-authored directive reads as the middle box between turns instead
    /// of a bubble wearing the operator's words. `operator_message` is the
    /// operator's own text whenever the forwarded turn is NOT their words: the
    /// host persists it as their user row so the transcript still shows what
    /// they typed, beside the directive the loop ran on.
    Forward {
        message: String,
        channel: Option<String>,
        operator_message: Option<String>,
    },
}

/// The result of an operator-triggered (or model-triggered) compaction,
/// returned so both the `/compact` command and the gateway's Compact endpoint
/// render the same numbers. `context_window_tokens`/`budget_tokens` are the
/// SESSION-RESOLVED denominators (per-profile override → model catalog →
/// global default, off the same `ContextUsageReport` the meter reads) — the
/// global `[agent.loop]` default made a profile-overridden session report
/// pressures against a window it doesn't run (e2e audit F-E2E-2 residual).
pub struct CompactOutcome {
    pub agent: Option<String>,
    /// The strategy that ACTUALLY produced the summary — the configured
    /// strategy degrades to the preview digest when the summarizer call
    /// fails, and the receipt must name what the checkpoint carries.
    pub strategy: config::CompactionStrategy,
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub context_window_tokens: usize,
    pub budget_tokens: usize,
    pub window_messages: usize,
    pub summarized_messages: usize,
    pub summary_chars: usize,
    pub checkpoint_id: String,
    pub read_files: usize,
    pub modified_files: usize,
}

/// Route `text` through the slash-command surface. Messages that do not begin
/// with `/` return [`SlashDispatch::NotACommand`] and fall through to the
/// agent unchanged. The session is created on demand (mirroring the agent
/// path, which auto-creates on first message). `attachments` are the message's
/// already-ingested attachments — text ones are folded into the `/goal`
/// document bridge; every other command ignores them.
pub async fn dispatch_slash_command(
    runtime: &OxAgentRuntime,
    session_id: &str,
    text: &str,
    attachments: &[MessageAttachment],
) -> Result<SlashDispatch> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return Ok(SlashDispatch::NotACommand);
    }
    let config = runtime.generation().config.clone();
    let features = config.features;
    // Master switch for the whole slash surface. The dispatcher is called
    // before the single-active-run guard and before dispatch, so an operator
    // who wants a bare agent chat (no command surface at all) gets exactly
    // that — the text is never forwarded to the model as a literal message.
    if !features.slash_commands {
        return Ok(SlashDispatch::Handled {
            response:
                "Slash commands are disabled (`[features] slash_commands = false` in the config)."
                    .to_string(),
            receipt: SlashReceipt::Chat,
        });
    }
    let session_id = session_id.to_string();
    let sessions = runtime.sessions();
    if !sessions.exists(&session_id).await {
        sessions.create(&session_id, None, "slash").await?;
    }
    let (command, args) = match trimmed.split_once(char::is_whitespace) {
        Some((command, rest)) => (command, rest.trim()),
        None => (trimmed, ""),
    };
    let response = match command {
        "/help" => help_text(),
        "/goal" => {
            let reply = cmd_goal(runtime, &session_id, args, attachments).await?;
            return Ok(SlashDispatch::Handled {
                response: reply.text,
                receipt: reply.receipt,
            });
        }
        "/plan" => match cmd_plan(runtime, &session_id, args).await? {
            PlanCommandOutcome::Replied(text) => text,
            PlanCommandOutcome::Forwarded(message) => {
                // The forwarded text IS the operator's request (plan mode
                // runs it under the clamp), so it stays their user row.
                return Ok(SlashDispatch::Forward {
                    message,
                    channel: None,
                    operator_message: None,
                });
            }
        },
        "/status" => cmd_status(runtime, &session_id).await?,
        "/compact" => {
            // `compact_session` writes the receipt row itself (one system row
            // naming the checkpoint), so the host owes no reply row.
            return Ok(SlashDispatch::Handled {
                response: cmd_compact(runtime, &session_id).await?,
                receipt: SlashReceipt::Recorded,
            });
        }
        "/clear" => cmd_clear(runtime, &session_id).await?,
        "/undo" => {
            if !config.agent.loop_config.checkpoint_tools {
                "Workspace checkpoints are disabled (`[agent.loop] checkpoint_tools = false`) — nothing to undo."
                    .to_string()
            } else {
                cmd_undo(runtime, &session_id).await?
            }
        }
        "/diff" => {
            if !config.agent.loop_config.checkpoint_tools {
                "Workspace checkpoints are disabled (`[agent.loop] checkpoint_tools = false`) — no checkpoint diff is available."
                    .to_string()
            } else {
                cmd_diff(runtime, &session_id).await?
            }
        }
        "/init" => cmd_init(runtime, &session_id).await?,
        "/model" => cmd_model(runtime, &session_id, args).await?,
        "/benchmark-mode" => cmd_benchmark_mode(runtime, &session_id, args).await?,
        "/auto-pick-model-for-turn" => {
            if !config.brain_router.enabled {
                "Auto routing is disabled (`[brain_router] enabled = false` in the config)."
                    .to_string()
            } else {
                cmd_auto_pick_model_for_turn(runtime, &session_id, args).await?
            }
        }
        "/skill" => {
            if !features.skills {
                "Agent Skills are disabled (`[features] skills = false` in the config).".to_string()
            } else {
                match cmd_skill(runtime, &session_id, trimmed, args).await? {
                    SkillCommandOutcome::Replied(text) => text,
                    SkillCommandOutcome::Forwarded {
                        directive,
                        operator_message,
                    } => {
                        return Ok(SlashDispatch::Forward {
                            message: directive,
                            channel: Some(skills::SKILL_CHANNEL.to_string()),
                            operator_message: Some(operator_message),
                        });
                    }
                }
            }
        }
        "/create-skill" => {
            if !features.skills {
                "Agent Skills are disabled (`[features] skills = false` in the config).".to_string()
            } else {
                match cmd_create_skill(runtime, &session_id, trimmed, args).await? {
                    CreateSkillOutcome::Replied(text) => text,
                    CreateSkillOutcome::Forwarded {
                        directive,
                        operator_message,
                    } => {
                        return Ok(SlashDispatch::Forward {
                            message: directive,
                            channel: Some(skills::SKILL_CHANNEL.to_string()),
                            operator_message: Some(operator_message),
                        });
                    }
                }
            }
        }
        "/stats" => {
            if !features.session_stats {
                "Session stats are disabled (`[features] session_stats = false`).".to_string()
            } else {
                cmd_stats(runtime, &session_id).await?
            }
        }
        "/consult" => {
            if !config.consult.enabled {
                "Consult is disabled (`[consult] enabled = false` in the config).".to_string()
            } else {
                cmd_consults(runtime, &session_id).await?
            }
        }
        "/feedback" => cmd_feedback(runtime, &session_id, args).await?,
        other => match custom::resolve(runtime, &session_id, other, args).await? {
            Some(message) => {
                // The command file's body IS the forwarded turn by design
                // (`$ARGUMENTS` substituted), so it stays a user row.
                return Ok(SlashDispatch::Forward {
                    message,
                    channel: None,
                    operator_message: None,
                });
            }
            None => custom::unknown_command_message(runtime, &session_id, other).await,
        },
    };
    Ok(SlashDispatch::Handled {
        response,
        receipt: SlashReceipt::Chat,
    })
}

fn help_text() -> String {
    [
        "Available commands:",
        "  /goal [text|pause|resume|clear|replace <text>]  The session goal lifecycle. Bare `/goal` shows full status; `<text>` sets/replaces it; `pause`/`resume` park and revive the loop; `clear` unpins. @-mention a document to pin it as the goal: `/goal @docs/plan.md`.",
        "  /plan [on|off] Toggle plan mode — the agent stays read-only until it presents a plan you approve. Bare toggles. With other text (`/plan research the release gaps`) plan mode turns on and the text runs as the read-only research turn.",
        "  /status        Show the live context report (tokens vs budget, breakdown, history shape, goal).",
        "  /stats         Show cumulative session usage (runs, token totals, decode throughput, per-model and per-status breakdowns).",
        "  /consult       List this session's Big-Brain consults (answer, profile, cost, status).",
        "  /compact       Compact the session context now (summarize older history, keep the recent window).",
        "  /undo          Revert the last AI edit (the workspace is rewound to the checkpoint taken before it). Repeat to walk back further.",
        "  /diff          Show the last AI edit's diff (changes since the last checkpoint) — the review side of `/undo`.",
        "  /init          Analyze the workspace and write a starter AGENTS.md (stack, build/test commands) — only when none exists.",
        "  /model [name]  Switch this session's agent (bare lists the configured agents). `/model default` clears the override.",
        "  /benchmark-mode [on|off]  Toggle benchmark-engineer mode — the session's system prompt switches to the benchmark-engineer preset (author/run/analyze benchmarks through the tools). Bare toggles.",
        "  /auto-pick-model-for-turn [off]  Arm Auto routing for the next message — the router picks the model, runs that turn on it, and pins it for the chat. `off` disarms.",
        "  /skill [name]  Bare lists enabled skills. `/skill <name> [prompt]` loads a skill and runs the agent with it active.",
        "  /create-skill [name] [what it should do]  Write Agent Skill packages. `/create-skill <name>` scaffolds a valid package under .agents/skills; `/create-skill <name> <what it should do>` drafts the body in a turn. Bare derives the name from the session title.",
        "  /feedback <text>  Record session feedback (a note to the operator — never sent to the model). Bare `/feedback` shows usage.",
        "  /clear         Clear the session transcript (goal and settings are kept).",
        "  /help          Show this list.",
        "  Custom commands — any `<name>.md` under the workspace's `.agents/commands/` directory is a command: `/name [args]` runs the file's prompt with `$ARGUMENTS` replaced by the args.",
    ]
    .join("\n")
}

/// `/skill` either replies inline (bare list, unknown name, disabled skill)
/// or forwards a force-loaded skill to the agent loop.
enum SkillCommandOutcome {
    /// A textual reply to surface in place of an agent turn.
    Replied(String),
    /// The loop-authored turn to forward — the skill directive — plus the
    /// operator's own `/skill …` line, which the host persists as their user
    /// row so the skill body never renders as their words.
    Forwarded {
        directive: String,
        operator_message: String,
    },
}

/// `/skill` Bare lists every enabled skill (name +
/// short description + scope). `/skill <name> [args]` force-loads the named
/// skill's instructions and forwards them as the loop's own turn, so the model
/// runs with the skill active regardless of description-based triggering.
/// Unknown and disabled skills reply inline without a turn.
async fn cmd_skill(
    runtime: &OxAgentRuntime,
    session_id: &str,
    command: &str,
    args: &str,
) -> Result<SkillCommandOutcome> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let generation = runtime.generation();
    let bundled_root = generation
        .config
        .agent
        .loop_config
        .skills_bundled_root
        .clone();
    let user_root = generation.config.agent.loop_config.skills_user_root.clone();
    let catalog = if user_root.is_none() && bundled_root.is_none() {
        skills::SkillCatalog::discover(&workspace)
    } else {
        skills::SkillCatalog::discover_all(
            &workspace,
            bundled_root.as_deref(),
            user_root.as_deref(),
        )
    };
    let catalog = match catalog {
        Ok(catalog) => catalog,
        Err(error) => return Ok(SkillCommandOutcome::Replied(format!("Error: {error}"))),
    };

    // Layer enabled state: a disabled skill is neither listed nor invocable.
    let disabled = runtime
        .sessions()
        .skill_overrides()
        .await
        .into_iter()
        .filter(|(_, _, enabled)| !enabled)
        .map(|(scope, name, _)| (scope, name))
        .collect::<std::collections::HashSet<(String, String)>>();
    let is_enabled = |skill: &skills::SkillSummary| {
        !disabled.contains(&(skill.scope.as_str().to_string(), skill.name.clone()))
    };

    let args = args.trim();
    if args.is_empty() {
        // Bare `/skill` lists every enabled skill.
        let mut lines = vec!["Enabled Agent Skills:".to_string()];
        let mut enabled = 0usize;
        for skill in catalog.list().into_iter().filter(|s| is_enabled(s)) {
            enabled += 1;
            let one_liner = skill
                .short_description
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| skill.description.clone());
            lines.push(format!(
                "  /skill {} — {} ({})",
                skill.name,
                one_liner,
                skill.scope.as_str()
            ));
        }
        // A package that could not be loaded is its own state, not a gap in
        // the listing: the operator sees WHICH file broke and why, while
        // every other skill stands.
        for broken in catalog.broken_skills() {
            lines.push(format!(
                "  {} could not be loaded: {} ({})",
                broken.name,
                broken.reason,
                broken.scope.as_str()
            ));
        }
        if enabled == 0 {
            lines.push("No enabled skills. Install one under .agents/skills or enable it from the Skills tab.".to_string());
        } else {
            lines.push(
                "Use `/skill <name> [prompt]` to load a skill and run the agent with it active."
                    .to_string(),
            );
        }
        return Ok(SkillCommandOutcome::Replied(lines.join("\n")));
    }

    // `/skill <name> [prompt]` — split the name from the optional prompt.
    let (name, prompt) = match args.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (args, ""),
    };
    // A broken package names itself: the skill exists, and the file that
    // broke is the answer — not "unknown skill", which sends the operator
    // looking for a skill they already have.
    if let Some(broken) = catalog
        .broken_skills()
        .iter()
        .find(|entry| entry.name == name)
    {
        return Ok(SkillCommandOutcome::Replied(format!(
            "Skill `{name}` could not be loaded: {}",
            broken.reason
        )));
    }
    let summary = catalog.list().into_iter().find(|s| s.name == name);
    let Some(summary) = summary else {
        let available = catalog
            .list()
            .into_iter()
            .filter(|s| is_enabled(s))
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(SkillCommandOutcome::Replied(format!(
            "Unknown skill `{name}`.{}",
            if available.is_empty() {
                " No enabled skills available.".to_string()
            } else {
                format!(" Available: {available}")
            }
        )));
    };
    if !is_enabled(summary) {
        return Ok(SkillCommandOutcome::Replied(format!(
            "Skill `{name}` is disabled. Enable it from the Skills tab or `oxagent skills enable {name}`."
        )));
    }
    let document = match catalog.load(name) {
        Ok(document) => document,
        Err(error) => return Ok(SkillCommandOutcome::Replied(format!("Error: {error}"))),
    };
    // The directive is the loop's own turn: a label line (the transcript
    // divider the desktop renders between turns), the skill body, and the
    // operator's prompt. The operator's own `/skill …` line stays out of it —
    // the host persists that as their user row, so the skill body never
    // renders as a chat bubble wearing their words.
    let mut directive = format!(
        "Skill: {name}\n\nThe operator force-loaded this skill for this turn. Follow its \
         instructions to answer the request below, and do not echo or quote this document back \
         to them.\n\n{}",
        document.instructions.trim()
    );
    directive.push_str("\n\n---\n\n");
    if prompt.is_empty() {
        // No prompt ⇒ the skill body alone is the task. Nudge the model to act
        // on it rather than wait for a follow-up.
        directive.push_str("Apply this skill to the current workspace as appropriate.");
    } else {
        directive.push_str(prompt);
    }
    Ok(SkillCommandOutcome::Forwarded {
        directive,
        operator_message: command.to_string(),
    })
}

/// `/create-skill` either writes a package itself or forwards a drafting turn —
/// the split is whether the operator said what the skill should do.
enum CreateSkillOutcome {
    /// A textual reply: the scaffold landed, or the command refused.
    Replied(String),
    /// The drafting turn to forward, plus the operator's own `/create-skill …`
    /// line, which the host persists as their user row so the directive never
    /// wears their words.
    Forwarded {
        directive: String,
        operator_message: String,
    },
}

/// A derived name stays well under the catalog's own limit, so a truncated
/// title can never produce a name the create path then rejects.
const MAX_DERIVED_SKILL_NAME_BYTES: usize = 48;

/// `/create-skill [name] [description…]` — the in-chat creation path for
/// operators who do not keep skills in a dotfiles repo. Bare derives a name from
/// the session title, `<name>` scaffolds that name, and `<name> <what it should
/// do>` forwards a drafting turn that writes the package with the ordinary
/// tools.
///
/// The scaffold goes through `SkillCatalog::create`, so the package is valid by
/// construction (frontmatter name matched to the directory, non-empty body) and
/// discoverable the moment it lands. It is created with `advertise: false`: an
/// unfinished body must not spend brief budget or mislead the model, while
/// `/skill <name>` still loads it. Plan mode refuses — it holds the session to
/// read-only effect, and scaffolding writes a file.
async fn cmd_create_skill(
    runtime: &OxAgentRuntime,
    session_id: &str,
    command: &str,
    args: &str,
) -> Result<CreateSkillOutcome> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let session_meta = runtime.sessions().metadata(&session_id.to_string()).await;
    let plan_mode = session_meta
        .as_ref()
        .and_then(plan_mode_override)
        .unwrap_or(false);
    if plan_mode {
        return Ok(CreateSkillOutcome::Replied(
            "Plan mode is on — the session is read-only until a plan is approved, and \
             `/create-skill` writes a package. Toggle `/plan off` to create one."
                .to_string(),
        ));
    }

    let args = args.trim();
    let (explicit_name, description) = match args.split_once(char::is_whitespace) {
        Some((name, rest)) => (Some(name.trim()), rest.trim()),
        None if args.is_empty() => (None, ""),
        None => (Some(args), ""),
    };
    let name = match explicit_name {
        Some(name) => name.to_string(),
        None => derived_skill_name(session_meta.as_ref().and_then(|meta| meta.title.as_deref())),
    };

    if description.is_empty() {
        let draft = skills::SkillDraft {
            name: name.clone(),
            description: format!("TODO: one line on when to use {name}."),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: false,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: scaffold_skill_body(&name),
        };
        let reply = match skills::SkillCatalog::create(&workspace, &draft) {
            Ok(summary) => format!(
                "Created `.agents/skills/{name}/SKILL.md` — a valid package with a TODO body, \
                 hidden from the model's brief until you fill it in (Skills tab → \"Show in the \
                 model's skill brief\"). `/create-skill {name} <what it should do>` drafts the \
                 body for you instead, or load the scaffold now with `/skill {name}`.",
                name = summary.name
            ),
            Err(error) => format!("Could not create skill `{name}`: {error}"),
        };
        return Ok(CreateSkillOutcome::Replied(reply));
    }

    // The body is the model's work: the loop forwards a directive and writes the
    // package with the ordinary tools, then proves it parses with `skill_load`.
    let directive = format!(
        "Skill: create {name}\n\n\
         Create an Agent Skill package in this workspace.\n\n\
         Name: {name}\n\
         It should: {description}\n\n\
         Write exactly one file, `.agents/skills/{name}/SKILL.md`:\n\
         - Frontmatter: `name: {name}` (it must equal the directory name), a one-line \
         `description:` of at most 250 characters saying when to use it, and optionally \
         `triggers:` — short lowercase keywords that should fire it.\n\
         - Body: when to use it, the concrete steps, the commands to run, and the check that \
         proves the work landed. Write for a future run that has none of this conversation's \
         context; no secrets and no machine-specific absolute paths.\n\n\
         Then call `skill_load` with name `{name}` to prove the package parses. If it reports a \
         problem, fix the file and retry once. Reply with the path, the description line, and \
         whether `skill_load` succeeded."
    );
    Ok(CreateSkillOutcome::Forwarded {
        directive,
        operator_message: command.to_string(),
    })
}

/// The name a bare `/create-skill` scaffolds: the session title folded to the
/// catalog's name alphabet (lowercase letters, digits, single hyphens). An
/// unnameable title falls back to `new-skill` — a name to rename beats a create
/// that refuses.
fn derived_skill_name(title: Option<&str>) -> String {
    let mut slug = String::new();
    let mut pending_hyphen = false;
    for character in title.unwrap_or_default().chars() {
        if !character.is_ascii_alphanumeric() {
            pending_hyphen = true;
            continue;
        }
        if pending_hyphen && !slug.is_empty() && slug.len() < MAX_DERIVED_SKILL_NAME_BYTES {
            slug.push('-');
        }
        pending_hyphen = false;
        if slug.len() < MAX_DERIVED_SKILL_NAME_BYTES {
            slug.push(character.to_ascii_lowercase());
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "new-skill".to_string()
    } else {
        slug
    }
}

/// The body a scaffolded package starts with: headings that name what an
/// operator still has to answer, so the package teaches its own shape.
fn scaffold_skill_body(name: &str) -> String {
    format!(
        "# {name}\n\n\
         <!-- One workflow, written for a run that has none of the conversation that\n\
         produced it. Replace every TODO. -->\n\n\
         ## When to use\n\n\
         TODO: the trigger — what the operator says, or what the workspace looks like.\n\n\
         ## Steps\n\n\
         1. TODO: the first concrete step, with the exact command when there is one.\n\n\
         ## Verify\n\n\
         TODO: the check that proves the work landed.\n"
    )
}

/// `/init` — analyze the workspace and scaffold a tailored AGENTS.md context
/// file. Detection is manifest-driven
/// (Cargo.toml / package.json / pyproject.toml / go.mod + README title + git
/// presence); the file is written only when no AGENTS.md exists, so operator
/// content is never overwritten.
async fn cmd_init(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    match crate::project_init::scaffold_agents_md(&workspace) {
        Ok(outcome) if outcome.written => Ok(format!(
            "Created {} from the detected project stack — edit it to fit, and the agent will load it on every context build.",
            outcome.path
        )),
        Ok(outcome) => Ok(format!(
            "{} already exists — left untouched. Delete it and run /init again to regenerate from the detected stack.",
            outcome.path
        )),
        Err(error) => Ok(format!("Error: {error}")),
    }
}

/// `/undo` — revert the last AI edit. The runner
/// auto-checkpoints the workspace before every mutation, so this restores
/// the pre-edit state; the checkpoint is popped so
/// a repeated `/undo` walks back one edit at a time.
async fn cmd_undo(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    match crate::checkpoints::undo_last_checkpoint(runtime, session_id).await {
        Ok(Some(outcome)) => {
            let mut response = format!(
                "Undid the last edit: {} path(s) reverted (checkpoint {}).",
                outcome.reverted.len(),
                &outcome.snapshot[..outcome.snapshot.len().min(12)]
            );
            if !outcome.reverted.is_empty() {
                response.push_str("\nReverted: ");
                response.push_str(&outcome.reverted.join(", "));
            }
            Ok(response)
        }
        Ok(None) => Ok(
            "Nothing to undo — no edit has been checkpointed in this workspace yet.".to_string(),
        ),
        Err(error) => Ok(format!("Error: {error}")),
    }
}

/// `/diff` — show the changes since the last checkpoint.
/// The runner auto-checkpoints before every mutation, so this is
/// the last AI edit's diff — the review side of `/undo`.
async fn cmd_diff(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    const DIFF_CAP_CHARS: usize = 8000;
    let diff = match crate::checkpoints::diff_last_edit(runtime, session_id).await {
        Ok(diff) => diff,
        Err(error) => return Ok(format!("Error: {error}")),
    };
    if diff.trim().is_empty() {
        return Ok(
            "No un-checkpointed changes — the workspace matches the last checkpoint.".to_string(),
        );
    }
    if diff.len() > DIFF_CAP_CHARS {
        // Slice at the nearest char boundary so a multibyte character is
        // never split mid-sequence.
        let mut end = DIFF_CAP_CHARS;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        return Ok(format!(
            "{}\n…[diff truncated — {} bytes shown; use the project explorer for the full view]",
            &diff[..end],
            end
        ));
    }
    Ok(diff)
}

/// `/model [name]` — switch the session's agent. Bare lists the configured
/// agents, the current session
/// selection, and the default. `/model <name>` resolves the selector through
/// the same `resolve_agent_selector` the gateway's PATCH `/sessions/:id/agent`
/// uses (exact, case-insensitive, normalized, fuzzy) and pins it as the
/// session override — the next turn runs on that agent. `/model default`
/// clears the override back to the pool default.
async fn cmd_model(runtime: &OxAgentRuntime, session_id: &str, args: &str) -> Result<String> {
    let agents = runtime.generation().agents.clone();
    let default = agents.default_agent_name().map(str::to_string);
    let current = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .as_ref()
        .and_then(|meta| crate::agent::selected_agent(Some(meta)));

    if args.is_empty() {
        let mut names = vec![crate::agent::AUTO_AGENT_ID.to_string()];
        names.extend(agents.agent_names());
        let mut lines = vec!["Configured agents:".to_string()];
        for name in names {
            let marker = if Some(&name) == current.as_ref() {
                " (current)"
            } else if Some(&name) == default.as_ref() {
                " (default)"
            } else {
                ""
            };
            lines.push(format!("  {name}{marker}"));
        }
        if let Some(default) = default {
            lines.push(format!("Default: {default}"));
        }
        lines.push(
            "Use `/model <name>` to switch this session, or `/model default` to clear the override."
                .to_string(),
        );
        return Ok(lines.join("\n"));
    }

    if args == "default" {
        runtime
            .sessions()
            .update_metadata(&session_id.to_string(), |meta| {
                crate::agent::apply_selected_agent(meta, None);
            })
            .await?;
        return Ok(match default {
            Some(default) => {
                format!("Session override cleared — back to the default agent {default}.")
            }
            None => "Session override cleared.".to_string(),
        });
    }

    // A pin is built here so the thread can send on it immediately; a
    // connection that no longer exists reports why, instead of falling through
    // to the profile-name list.
    if let Err(error) = agents.ensure_pinned_agent(Some(args)).await {
        return Ok(error.to_string());
    }
    let resolved = match agents.resolve_agent_selector(Some(args)) {
        Ok(resolved) => resolved,
        Err(_) => {
            let mut names = agents.agent_names();
            names.insert(0, crate::agent::AUTO_AGENT_ID.to_string());
            return Ok(format!(
                "Unknown agent `{args}`. Available: {}",
                names.join(", ")
            ));
        }
    };
    let Some(name) = resolved else {
        return Ok("No agent selected.".to_string());
    };
    runtime
        .sessions()
        .update_metadata(&session_id.to_string(), |meta| {
            crate::agent::apply_selected_agent(meta, Some(&name));
        })
        .await?;
    Ok(format!(
        "Session agent set to {name} — the next turn runs on it."
    ))
}

/// The prompt-catalog preset `/benchmark-mode` toggles.
const BENCHMARK_ENGINEER_PRESET_ID: &str = "benchmark-engineer";

/// `/benchmark-mode [on|off]` — toggle benchmark-engineer mode. On pins the
/// `benchmark-engineer` preset's body as the session's system-prompt override
/// (the same override the desktop's System Prompt… modal and
/// `PATCH /sessions/:id/system-prompt` write): the agent runs as a benchmark
/// engineer — authoring, running, and analyzing benchmarks through the
/// benchmark tools. Bare toggles; `off` only clears what benchmark mode set
/// (a custom override is never silently replaced by a bare toggle or
/// silently destroyed by `off`). Works in every composer mode — the swarm
/// parent turn reads session overrides too.
async fn cmd_benchmark_mode(
    runtime: &OxAgentRuntime,
    session_id: &str,
    args: &str,
) -> Result<String> {
    let Some(preset) = runtime
        .store()
        .get_prompt_asset(BENCHMARK_ENGINEER_PRESET_ID)
        .await?
    else {
        return Ok(format!(
            "The `{BENCHMARK_ENGINEER_PRESET_ID}` preset is missing from the prompt catalog — the gateway may be stale or pointed at an older build; restart it (`cargo build --release -p oxagent` + a fresh `gateway start`) and re-run `prepare:gateway` for the desktop app."
        ));
    };
    let current = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .as_ref()
        .and_then(shared::types::system_prompt_override);
    let is_on = current.as_deref() == Some(preset.body.as_str());

    let enable = match args {
        "" => !is_on,
        "on" => true,
        "off" => false,
        other => {
            return Ok(format!(
                "Unknown argument `{other}` — use `/benchmark-mode` (toggle), `/benchmark-mode on`, or `/benchmark-mode off`."
            ));
        }
    };

    if enable {
        // A bare toggle never silently replaces operator-authored text —
        // an explicit `/benchmark-mode on` is required for that.
        if args.is_empty() && current.is_some() {
            return Ok(
                "A custom system-prompt override is active — `/benchmark-mode on` replaces it, or clear it first (the System Prompt modal, or `oxagent sessions system-prompt --clear`)."
                    .to_string(),
            );
        }
        runtime
            .sessions()
            .set_system_prompt(&session_id.to_string(), Some(preset.body.clone()))
            .await?;
        // Benchmark-engineer sessions work through the benchmark tools, and
        // the trio is operator-surface-gated (empty keyword triggers) — this
        // command is one of its admission surfaces, so the enable must admit
        // the whole domain table. Admissions persist; `off` leaves them (a
        // session that touched benchmarks keeps the surface stable).
        let domain_names = shared::types::all_domain_tool_names();
        runtime
            .sessions()
            .update_metadata(&session_id.to_string(), |meta| {
                shared::types::apply_domain_tools_admission(meta, &domain_names);
            })
            .await?;
        return Ok(format!(
            "Benchmark mode on — the agent runs as a benchmark engineer (system prompt: `{}`). The next turn uses it.",
            preset.id
        ));
    }

    if is_on {
        runtime
            .sessions()
            .set_system_prompt(&session_id.to_string(), None)
            .await?;
        return Ok(
            "Benchmark mode off — the session falls back to the agent's configured prompt."
                .to_string(),
        );
    }
    if current.is_some() {
        return Ok(
            "Benchmark mode is off (a custom system-prompt override is active — left untouched)."
                .to_string(),
        );
    }
    Ok("Benchmark mode is already off.".to_string())
}

/// `/auto-pick-model-for-turn [off]` — arm one-shot Auto routing for the
/// next message send. The gateway's send paths consume the flag: the armed
/// message runs through the Brain Router (decision, pin to
/// `oxagent.agent`, turn on the chosen model), then the flag clears.
/// Later messages run on the pinned model directly — no router call, so the
/// provider prefix cache stays stable until the next re-route (a model
/// change resets it). `off` disarms.
async fn cmd_auto_pick_model_for_turn(
    runtime: &OxAgentRuntime,
    session_id: &str,
    args: &str,
) -> Result<String> {
    match args {
        "" | "on" => {
            runtime
                .sessions()
                .update_metadata(&session_id.to_string(), |meta| {
                    shared::types::apply_route_next(meta, true);
                })
                .await?;
            Ok("Auto routing armed — your next message runs through the router: it picks the model, runs that turn on it, and pins the pick for this chat (a model change resets the prefix cache). Later messages run on the pinned model; send `/auto-pick-model-for-turn` again to re-route.".to_string())
        }
        "off" => {
            runtime
                .sessions()
                .update_metadata(&session_id.to_string(), |meta| {
                    shared::types::apply_route_next(meta, false);
                })
                .await?;
            Ok("Auto routing disarmed — your next message runs normally.".to_string())
        }
        other => Ok(format!(
            "Unknown argument `{other}` — use `/auto-pick-model-for-turn` (arm) or `/auto-pick-model-for-turn off` (disarm)."
        )),
    }
}

/// `/stats` — cumulative session usage: run
/// count, prompt/completion token totals, decode throughput, tool-call count,
/// and per-model and per-status breakdowns over the session's persisted
/// `agent_runs`. Pure DB aggregation — no LLM call. Shares the reduction with
/// the gateway's
/// `GET /sessions/:id/stats` endpoint via [`crate::session_stats::session_stats`].
async fn cmd_stats(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    let Some(stats) = crate::session_stats::session_stats(runtime, session_id).await? else {
        return Ok("No agent runs in this session yet.".to_string());
    };
    let mut lines = vec![format!(
        "{} run(s) · {} prompt + {} completion tokens ({} total) · {} tool call(s)",
        stats.runs,
        stats.prompt_tokens,
        stats.completion_tokens,
        stats.total_tokens,
        stats.tool_calls
    )];
    // Tool success rate — the "is it actually succeeding" read, measured
    // from the persisted per-result errors (F6: "success rate" observable,
    // not vibes). n/a until the session has tool results.
    let rate = match stats.tool_success_rate_bps {
        Some(bps) => format!("{:.1}%", f64::from(bps) / 100.0),
        None => "n/a".to_string(),
    };
    lines.push(format!(
        "Tool success: {} of {} results errored — rate {rate}",
        stats.tool_errors, stats.tool_results
    ));
    // Decode throughput: the operator's "how fast is this session actually
    // running" read, over the steps that measured a window. The coverage
    // clause is the honesty half — a partially measured session's rate
    // describes the steps it covers, not the whole session.
    lines.push(format!(
        "Throughput: {}",
        crate::session_stats::decode_throughput_text(crate::session_stats::DecodeThroughput {
            rate: stats.decode_tokens_per_second,
            decode_steps: stats.decode_steps,
            steps: stats.steps,
            usage_less_steps: stats.usage_less_steps,
        },)
    ));
    let models = stats
        .by_model
        .iter()
        .map(|(model, ms)| {
            // The Context-float lens: neck-and-neck totals are not the same
            // bill when one model ran at a 91% cache hit — the split + cache
            // line rides beside the totals when the provider reported one.
            let split = if ms.prompt_tokens > 0 || ms.completion_tokens > 0 {
                format!(" (in {}, out {})", ms.prompt_tokens, ms.completion_tokens)
            } else {
                String::new()
            };
            let cache = if ms.cached_input_tokens > 0 || ms.cache_miss_tokens > 0 {
                format!(
                    " · cache {}% ({} miss)",
                    (ms.cached_input_tokens * 100)
                        / (ms.cached_input_tokens + ms.cache_miss_tokens),
                    ms.cache_miss_tokens,
                )
            } else {
                String::new()
            };
            format!(
                "  {model} — {} run(s), {} tokens{split}{cache}",
                ms.runs, ms.tokens
            )
        })
        .collect::<Vec<_>>();
    if !models.is_empty() {
        lines.push("Models:".to_string());
        lines.extend(models);
    }
    let statuses = stats
        .by_status
        .iter()
        .map(|(status, count)| format!("  {status}: {count}"))
        .collect::<Vec<_>>();
    if !statuses.is_empty() {
        lines.push("Statuses:".to_string());
        lines.extend(statuses);
    }
    // The consult bill — the operator's reach-up spend, beyond the per-turn
    // budget the model sees.
    if stats.consults > 0 {
        lines.push(format!(
            "Consults: {} reach-up(s) · {} prompt + {} completion tokens ({} total)",
            stats.consults,
            stats.consult_prompt_tokens,
            stats.consult_completion_tokens,
            stats.consult_total_tokens
        ));
    }
    Ok(lines.join("\n"))
}

/// `/consult` — operator read of this session's Big-Brain consults. Shares the
/// projection with the gateway's `GET /sessions/:id/consults` and the CLI's
/// `sessions consults` via [`crate::consults::list_session_consults`] — pure
/// DB + supervisor read, no LLM call. Mirrors the CLI printer's wording so the
/// two surfaces read identically.
/// `/feedback <text>` — record durable session feedback. The exact
/// semantics: surrounding
/// whitespace is discarded, everything else is stored verbatim (no
/// truncation, case folding, or control words — text that looks like another
/// command is feedback content), and a bare or whitespace-only call is a
/// usage error. Handled inline — never a model turn.
async fn cmd_feedback(runtime: &OxAgentRuntime, session_id: &str, args: &str) -> Result<String> {
    if args.trim().is_empty() {
        return Ok("Usage: /feedback <text> — record session feedback (a note to the operator, never sent to the model).".to_string());
    }
    let sessions = runtime.sessions();
    let feedback = sessions
        .add_session_feedback(&session_id.to_string(), args)
        .await?;
    Ok(format!(
        "Feedback recorded for session {}.",
        feedback.session_id
    ))
}

async fn cmd_consults(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    let projection = crate::consults::list_session_consults(runtime, session_id).await?;
    if projection.consults.is_empty() {
        return Ok("No consults in this session yet.".to_string());
    }
    let mut lines = vec!["Consults (newest first):".to_string()];
    // The live per-turn budget, when the turn is capped and active — the
    // operator-facing sibling of the footer the model sees.
    if let Some(budget) = &projection.turn_budget {
        lines.push(format!(
            "  [consult budget: {}/{} used this turn, {} remaining]",
            budget.used, budget.max, budget.remaining
        ));
    }
    for (index, consult) in projection.consults.iter().enumerate() {
        let agent = consult.selected_agent.as_deref().unwrap_or("?");
        // Cache hit-rate when the provider reports a breakdown — the
        // operator's window into whether the consult child's shared scaffold
        // is actually being served at the cached rate. The projection
        // coverage-gates the rate, so `None` is "unreported" while a present
        // 0% is a measured all-miss worth seeing.
        let cache = consult
            .cache_hit_rate_bps
            .map(|bps| format!(" ({}% cache hit)", bps / 100))
            .unwrap_or_default();
        lines.push(format!(
            "  {} [{}] Big Brain {agent} — {} tokens{cache}",
            index + 1,
            consult.status,
            consult.total_tokens
        ));
        if let Some(answer) = consult.final_response.as_deref().filter(|t| !t.is_empty()) {
            lines.push(format!("    {}", answer.replace('\n', " ")));
        }
    }
    Ok(lines.join("\n"))
}

/// `/goal` — the operator's goal surface over `runtime::goal`. Arms: bare
/// (full status read), `<text>` (set or replace — replacing resets usage and
/// iteration), `replace <text>` (explicit alias), `pause` / `resume`
/// (lifecycle), `complete [note]` (the operator's acceptance — the goal the
/// operator can see is finished while the verifier cannot confirm it),
/// `verify` (re-verify the last run before spending a turn), `clear`
/// (unpin + remove). Text attachments on the message (an
/// `@`-mentioned md, picked from the composer) fold in as goal documents:
/// their bounded excerpts join the objective, so the document itself becomes
/// what the agent chases every turn.
async fn cmd_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    args: &str,
    attachments: &[MessageAttachment],
) -> Result<SlashReply> {
    if !runtime.generation().config.goal.enabled {
        return Ok(SlashReply::chat(
            "Goal mode is disabled (`[goal] enabled = false` in the config).",
        ));
    }
    let goal_documents = if attachments.iter().any(|a| a.kind == AttachmentKind::Text) {
        // Resolve the same workspace the gateway ingested the mentions
        // against (session root, falling back to the configured workspace).
        let workspace = crate::checkpoints::session_workspace(runtime, session_id)
            .await
            .unwrap_or_else(|_| runtime.generation().config.agent.workspace.clone());
        attachments
            .iter()
            .filter(|a| a.kind == AttachmentKind::Text)
            .filter_map(|a| {
                crate::agent::text_attachment_excerpt(&workspace, a)
                    .map(|excerpt| (a.path.clone(), excerpt))
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let command = args.trim();

    if goal_documents.is_empty() {
        match command {
            "clear" => {
                let existed = crate::goal::clear_goal(runtime, session_id).await?;
                return Ok(if existed {
                    "Goal cleared. The session objective is unset until `/goal <text>` pins one."
                        .into()
                } else {
                    "No goal is set — nothing to clear.".into()
                });
            }
            "pause" => {
                let paused =
                    crate::goal::pause_goal(runtime, session_id, "operator paused").await?;
                return Ok(match paused {
                    Some(goal) => format!(
                        "Goal paused — the session stops working toward it until `/goal resume`. ({})",
                        goal_preview(&goal.objective)
                    )
                    .into(),
                    None => "No goal is set — nothing to pause.".into(),
                });
            }
            "resume" => {
                let outcome = match crate::goal::patch_goal(
                    runtime,
                    session_id,
                    shared::goal::SessionGoalPatch {
                        status: Some(shared::goal::GoalStatus::Active),
                        ..Default::default()
                    },
                )
                .await
                {
                    Ok(outcome) => outcome,
                    // The refusal sentence carries the machine-readable code
                    // the REST path maps to 409; the slash surface reports it
                    // as the operator's next action.
                    Err(shared::error::Error::Agent(message)) => {
                        return Ok(format!("Goal not resumed — {}", refusal_text(&message)).into())
                    }
                    Err(error) => return Err(error.into()),
                };
                if !outcome.changed {
                    return Ok("Goal is already active — nothing to resume.".into());
                }
                return Ok(match outcome.granted_iterations {
                    Some(granted) => format!(
                        "Goal resumed — granting {granted} more iterations (ceiling {}); \
                         starting now.",
                        outcome.goal.iteration_ceiling.unwrap_or_default()
                    )
                    .into(),
                    None => format!(
                        "Goal resumed — status active (iteration {}); starting now.",
                        outcome.goal.iteration
                    )
                    .into(),
                });
            }
            "verify" => {
                let goal = match crate::goal::retry_verification(runtime, session_id).await {
                    Ok(goal) => goal,
                    Err(shared::error::Error::Agent(message)) => {
                        return Ok(
                            format!("Verification not retried — {}", refusal_text(&message)).into(),
                        )
                    }
                    Err(error) => return Err(error.into()),
                };
                return Ok(match goal {
                    Some(goal) if goal.status == shared::goal::GoalStatus::Complete => {
                        "Goal is complete — there is nothing left to verify.".into()
                    }
                    Some(goal) => format!(
                        "Re-verifying run {} — the verdict is attempted before any new turn is \
                         spent (goal {}, iteration {}).",
                        goal.last_run_id.as_deref().unwrap_or("(none)"),
                        goal.status.as_str(),
                        goal.iteration
                    )
                    .into(),
                    None => "No goal is set — nothing to verify.".into(),
                });
            }
            _ if command == "complete" || command.starts_with("complete ") => {
                let note = command
                    .strip_prefix("complete")
                    .map(str::trim)
                    .filter(|note| !note.is_empty())
                    .map(str::to_string);
                let goal = crate::goal::complete_from_operator(runtime, session_id, note).await?;
                return Ok(format!(
                    "Goal complete — accepted by the operator (iteration {}). \
                     Replace… starts a new objective; the acceptance is recorded as its own \
                     verdict, so it never claims a machine verification.",
                    goal.iteration
                )
                .into());
            }
            _ => {}
        }
    }

    // Bare read: full status.
    if command.is_empty() && goal_documents.is_empty() {
        return Ok(render_goal_status(runtime, session_id).await?.into());
    }

    // Set / replace (`replace <text>` is an explicit alias — a new objective
    // overwrites an existing goal and resets usage).
    let text = command
        .strip_prefix("replace ")
        .map(str::trim)
        .unwrap_or(command);
    let mut objective = text.to_string();
    for (path, excerpt) in &goal_documents {
        if !objective.is_empty() {
            objective.push_str("\n\n");
        }
        objective.push_str(&format!("Goal document @{path}:\n{excerpt}"));
    }
    if objective.trim().is_empty() {
        return Ok(
            "Goal text cannot be empty — `/goal <text>` pins one, `/goal replace <text>` replaces it."
                .into(),
        );
    }
    // Identical consecutive re-send: re-arming the
    // same ACTIVE objective must be a no-op, not a replace — replace resets
    // usage and restarts verification, so an operator double-send silently
    // threw away the loop's progress and re-billed work already done.
    // `/goal replace <text>` stays the explicit reset verb.
    if let Some(state) = crate::goal::goal_state(runtime, session_id).await? {
        if state.goal.status == shared::goal::GoalStatus::Active
            && state.goal.objective == objective
        {
            return Ok(format!(
                "Goal already armed (iteration {}) — the loop keeps working it; `/goal replace \
                 <text>` resets usage and verification, `/goal pause` parks it.",
                state.goal.iteration
            )
            .into());
        }
    }
    let goal = crate::goal::set_goal(runtime, session_id, &objective, None).await?;
    let pinned = if goal_documents.is_empty() {
        format!(
            "Goal set: {} (status {}, budget {})",
            text,
            goal.status.as_str(),
            match goal.token_budget {
                Some(budget) => format!("{budget} tokens"),
                None => "unbounded".to_string(),
            }
        )
    } else {
        let paths = goal_documents
            .iter()
            .map(|(path, _)| format!("@{path}"))
            .collect::<Vec<_>>()
            .join(", ");
        if text.is_empty() {
            format!("Goal set from {paths}")
        } else {
            format!("Goal set: {text} (goal document(s): {paths})")
        }
    };
    // A landed set/replace is silent: the operator's own command line is
    // already the transcript's opening row and the loop's iteration mark
    // follows it, so a reply row would only repeat their words back in the
    // assistant's voice. The text still answers the CLI print and the REST
    // body (`todo` admission and the autonomous start are visible there, and
    // in the Progress HUD).
    Ok(SlashReply {
        text: format!(
            "{pinned} — the loop starts now and self-continues until the verifier passes the \
             objective."
        ),
        receipt: SlashReceipt::Silent,
    })
}

/// The bare `/goal` read: objective, status, iteration, budget usage, latest
/// verification, and the continuation posture.
async fn render_goal_status(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    let Some(state) = crate::goal::goal_state(runtime, session_id).await? else {
        let meta = runtime.sessions().metadata(&session_id.to_string()).await;
        return Ok(match meta.as_ref().and_then(session_objective) {
            // Both objective writers (`/goal`, PATCH) lock; an unlocked row
            // is reported as-is, never rewritten.
            Some(goal) if meta.is_some_and(|meta| objective_is_locked(&meta)) => format!(
                "Current goal: {goal}\n\
                 Pinned by `/goal` — `/goal clear` removes it."
            ),
            Some(goal) => format!(
                "Current goal: {goal}\n\
                 Unpinned (legacy) — `/goal <text>` re-pins it, `/goal clear` removes it."
            ),
            None => "No goal is set. Use `/goal <text>` to pin one.".to_string(),
        });
    };
    let goal = &state.goal;
    let mut lines = vec![format!("Goal: {}", goal.objective)];
    let budget = match goal.token_budget {
        Some(budget) => format!("{}/{} tokens", goal.tokens_used, budget),
        None => format!("{} tokens used (unbounded)", goal.tokens_used),
    };
    let ceiling = goal
        .iteration_ceiling
        .map(|ceiling| format!("/{ceiling}"))
        .unwrap_or_default();
    let resumes = if goal.resume_count > 0 {
        format!(" · resumed ×{}", goal.resume_count)
    } else {
        String::new()
    };
    lines.push(format!(
        "Status: {} · iteration {}{ceiling} · {budget} · {} failed run(s) · {}s wall time{resumes}",
        goal.status.as_str(),
        goal.iteration,
        goal.consecutive_failures,
        goal.time_used_seconds,
    ));
    if let Some(reason) = goal.paused_reason {
        lines.push(format!(
            "Parked by: {} — {}",
            reason.as_str(),
            goal.paused_detail.as_deref().unwrap_or("(no detail)")
        ));
    }
    if let Some(verification) = &state.latest_verification {
        lines.push(format!(
            "Latest verification (iteration {}): {} — {}{}",
            verification.iteration,
            if verification.passed {
                "PASSED"
            } else {
                "FAILED"
            },
            verification.reason,
            verification
                .next_action
                .as_deref()
                .map(|next| format!(" (next: {next})"))
                .unwrap_or_default(),
        ));
    } else {
        lines.push("Latest verification: none yet.".to_string());
    }
    let config = &runtime.generation().config.goal;
    lines.push(format!(
        "Continuation: {} (cap {} iterations, pause after {} failure(s), verification {})",
        if config.continuation_enabled {
            "on"
        } else {
            "off"
        },
        config.max_iterations,
        config.failure_pause_threshold,
        if config.verify_enabled { "on" } else { "off" },
    ));
    lines.push(
        "`/goal pause` parks it · `/goal resume` revives · `/goal complete [note]` accepts it as \
         done · `/goal verify` re-runs the verifier · `/goal clear` unpins · `/goal <text>` \
         replaces it"
            .to_string(),
    );
    Ok(lines.join("\n"))
}

/// The operator-facing half of a goal refusal: the machine-readable code
/// (`goal_budget_exhausted: …`) is for REST clients, the sentence after it is
/// what the slash surface reports.
fn refusal_text(message: &str) -> String {
    match shared::goal::goal_refusal_code(message) {
        Some(code) => message[code.len()..]
            .trim_start_matches([':', ' '])
            .to_string(),
        None => message.to_string(),
    }
}

/// One-line preview of a goal for operator surfaces (`/status`, the clear
/// confirmation) — the full goal rides the session brief; these reports keep
/// one line per field.
fn goal_preview(goal: &str) -> String {
    const MAX_CHARS: usize = 120;
    let mut lines = goal.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or("").trim();
    let mut preview: String = first.chars().take(MAX_CHARS).collect();
    if first.chars().count() > MAX_CHARS {
        preview.push('…');
    }
    let extra_lines = lines.count();
    if extra_lines > 0 {
        preview.push_str(&format!(" (+{extra_lines} more lines)"));
    }
    preview
}

/// `/plan [on|off]` — toggle the per-session plan-mode override. Bare toggles
/// the current state. Any other text is an operator request, not a mode
/// argument: plan mode turns ON and the text forwards as the message
/// (`/plan research the release gaps` must not discard the
/// research and ack only the toggle; research DOES run in plan mode, that is
/// its design). `/plan replace`-style resets do not exist here — `on`/`off`
/// are the only mode verbs.
enum PlanCommandOutcome {
    Replied(String),
    /// The operator's text, to run as the message under plan mode.
    Forwarded(String),
}

async fn cmd_plan(
    runtime: &OxAgentRuntime,
    session_id: &String,
    args: &str,
) -> Result<PlanCommandOutcome> {
    let current = runtime
        .sessions()
        .metadata(session_id)
        .await
        .as_ref()
        .and_then(plan_mode_override)
        .unwrap_or(false);
    let trimmed = args.trim();
    let (target, forwarded) = match trimmed {
        "on" | "enable" => (true, None),
        "off" | "disable" => (false, None),
        "" => (!current, None),
        research => (true, Some(research.to_string())),
    };
    runtime
        .sessions()
        .set_plan_mode(session_id, Some(target))
        .await?;
    let ack = if target {
        "Plan mode enabled — the agent stays read-only until it presents a plan you approve."
            .to_string()
    } else {
        "Plan mode disabled — the agent can act immediately.".to_string()
    };
    Ok(match forwarded {
        Some(text) => PlanCommandOutcome::Forwarded(text),
        None => PlanCommandOutcome::Replied(ack),
    })
}

/// The agent whose profile serves operator-context reads (`/status`, the
/// operator compact) for this session: the session's pinned agent
/// (`oxagent.agent`) first, then a configured project default, else the pool
/// default. Passing raw `None` to `inspect_context`/`summarize_history`
/// skips the pin entirely — `resolve_name(None)` goes straight to the pool
/// default — so /status and the operator compact once profiled the WRONG
/// agent on a pinned session: model, window, and budget all read from
/// `or_small_grug` while the session ran `omen_alpha` (the e2e
/// audit F-E2E-2 residual, root-caused here). Same resolution chain as the
/// gateway's `agent_selector_for_session`.
async fn context_agent_for_session(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<String>> {
    let meta = runtime.sessions().metadata(&session_id.to_string()).await;
    let stored = meta
        .as_ref()
        .and_then(|meta| agent::selected_agent(Some(meta)));
    let project_default = meta
        .as_ref()
        .filter(|meta| shared::types::session_kind(meta) == shared::types::SessionKind::Project)
        .and_then(|_| {
            runtime
                .generation()
                .config
                .multi_agent
                .default_project_agent
                .clone()
        })
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let effective = stored
        .as_deref()
        .or(project_default.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let agents = &runtime.generation().agents;
    // A stored pin is rebuilt when the in-memory cache lost it, so `/agent`
    // keeps the thread's pick across restarts.
    if agents.ensure_pinned_agent(effective).await.is_err() {
        // A pin to a connection or profile that went away names nothing to
        // resolve. The report falls back to the default brain instead of failing
        // outright, the same way a send does.
        return Ok(None);
    }
    Ok(agents.resolve_agent_selector(effective).ok().flatten())
}

/// `/status` — read-only context report. Context building is a pure estimate
/// (no LLM call).
/// The operator-facing name for a context report's estimator basis (C14):
/// the raw enum string ("provider_anchored") is developer-speak in a
/// reply.
fn estimate_source_label(source: &str) -> &str {
    match source {
        "provider_anchored" => "provider-anchored",
        "heuristic" => "heuristic estimate",
        other => other,
    }
}

async fn cmd_status(runtime: &OxAgentRuntime, session_id: &String) -> Result<String> {
    let generation = runtime.generation();
    let context_agent = context_agent_for_session(runtime, session_id).await?;
    let (agent, usage) = generation
        .agents
        .inspect_context(session_id, "", context_agent.as_deref())
        .await?;
    // The resolved denominators (per-profile override → model catalog →
    // global default) off the same report the meter reads — the global
    // `[agent.loop]` default made a profile-overridden session report
    // pressures against a window it doesn't run (e2e audit F-E2E-2
    // residual).
    let window_tokens = usage.context_window_tokens;
    let budget = usage.budget_tokens;
    let window_pressure = usage.total_estimated_tokens as f32 / window_tokens.max(1) as f32;
    let budget_share = budget as f32 / window_tokens.max(1) as f32;
    let system = usage
        .system_prompt
        .estimated_tokens
        .saturating_add(usage.custom_system_prompt.estimated_tokens);
    let conversation = usage
        .recent_history
        .estimated_tokens
        .saturating_add(usage.current_user.estimated_tokens);
    let briefs = usage
        .session_brief
        .estimated_tokens
        .saturating_add(usage.workspace_brief.estimated_tokens);
    let goal = runtime
        .sessions()
        .metadata(session_id)
        .await
        .as_ref()
        .and_then(session_objective)
        .map(|goal| goal_preview(&goal))
        .unwrap_or_else(|| "(none)".to_string());
    // Compaction analytics: the
    // operator sees WHY the session compacted and how much each shed.
    let compactions = runtime.sessions().compressed_summaries(session_id, 3).await;
    let mut compaction_lines = String::new();
    for record in &compactions {
        compaction_lines.push_str(&format!(
            "\n  {}: {} -> {} messages",
            record.reason.as_str(),
            record.original_message_count,
            record.protected_message_count,
        ));
    }
    // Full Access is the composed state of the two autonomy dials
    // (unattended + full-access) — derived here from the effective values
    // (session override → config), never from a stored mode flag, and named
    // on the one-glance surface when active. The sandbox override honors the
    // same resolve-time invariant the runner enforces: a full-access
    // override without network policy enabled falls back to the configured
    // mode, so the line never names a mode that isn't in effect.
    let meta = runtime.sessions().metadata(session_id).await;
    let configured = &generation.config.security;
    let approval = meta
        .as_ref()
        .and_then(|meta| shared::types::approval_policy_override(meta))
        .and_then(|raw| {
            serde_json::from_value::<config::ApprovalPolicy>(serde_json::Value::String(
                raw.to_string(),
            ))
            .ok()
        })
        .unwrap_or(configured.approval_policy);
    let sandbox = meta
        .as_ref()
        .and_then(|meta| shared::types::sandbox_mode_override(meta))
        .and_then(|raw| {
            serde_json::from_value::<config::SandboxMode>(serde_json::Value::String(
                raw.to_string(),
            ))
            .ok()
        })
        .filter(|mode| {
            !matches!(mode, config::SandboxMode::FullAccess) || configured.network_policy.enabled
        })
        .unwrap_or(configured.sandbox_mode);
    let full_access = matches!(approval, config::ApprovalPolicy::Unattended)
        && matches!(sandbox, config::SandboxMode::FullAccess);
    let full_access_line = if full_access {
        "\nFull Access: yes"
    } else {
        ""
    };
    // chars/4 badly underestimates dense code output (e2e audit F-E2E-2
    // residual); when the session has provider-reported usage, surface the
    // provider-anchored projection as the honest headline correction.
    let projected_line = match usage.projected_total_tokens {
        Some(projected) => format!(
            "\nProvider-anchored estimate: ~{} tokens ({})",
            projected,
            estimate_source_label(&usage.estimated_tokens_source)
        ),
        None => String::new(),
    };
    Ok(format!(
        "Session status — model {}, agent {}\n\
         Context: ~{} tokens of the {}-token model window ({:.0}% of window); auto-compact budget {} ({:.0}% of window)\n\
         Breakdown — system {}, conversation {}, reasoning {}, summary {}, briefs {}, tools {}\n\
         History: {} messages ({} included, {} summarized)\n\
         Checkpoint: {}\n\
         Goal: {}\n\
         Recent compactions ({}):{}{}{}",
        usage.model,
        agent.as_deref().unwrap_or("default"),
        usage.total_estimated_tokens,
        window_tokens,
        window_pressure * 100.0,
        budget,
        budget_share * 100.0,
        system,
        conversation,
        usage.reasoning.estimated_tokens,
        usage.history_summary.estimated_tokens,
        briefs,
        usage.tool_count,
        usage.history_messages_total,
        usage.history_messages_included,
        usage.history_messages_summarized,
        usage.checkpoint_id.as_deref().unwrap_or("none"),
        goal,
        compactions.len(),
        compaction_lines,
        full_access_line,
        projected_line,
    ))
}

/// The receipt text for a completed compaction. The `/compact` reply, the
/// persisted receipt row, and the gateway's `POST /sessions/:id/compact`
/// response all come from here, so no surface can report the event in different
/// numbers or different words.
pub fn receipt_text(outcome: &CompactOutcome) -> String {
    shared::compaction::compaction_receipt_text(
        outcome.before_tokens,
        outcome.after_tokens,
        strategy_label(outcome.strategy),
        outcome.summarized_messages,
        outcome.summary_chars,
        outcome.read_files,
        outcome.modified_files,
    )
}

/// `/compact` — run the operator-equivalent compaction and report the result.
async fn cmd_compact(runtime: &OxAgentRuntime, session_id: &String) -> Result<String> {
    let outcome = compact_session(runtime, session_id).await?;
    Ok(receipt_text(&outcome))
}

/// `/clear` — clear the session transcript. Goal, settings, and work state
/// survive (unlike `clear_history`, which deletes the whole session row).
async fn cmd_clear(runtime: &OxAgentRuntime, session_id: &String) -> Result<String> {
    let sessions = runtime.sessions();
    let count = sessions.history_length(session_id).await;
    if count == 0 {
        return Ok("Nothing to clear — the transcript is already empty.".to_string());
    }
    sessions.truncate_messages_from_index(session_id, 0).await?;
    Ok(format!(
        "Cleared {count} messages from the session transcript. The goal and session settings are kept."
    ))
}

/// The compaction slots currently claimed, one per session.
///
/// Process-local on purpose, like the goal drain's per-session lock: the work
/// dies with the process, so a restart has nothing to clear. Keyed by SESSION,
/// never globally — one thread compacting must not hold up another.
/// Lock `runtime`'s compaction slot registry, tolerating a poisoned lock: it
/// holds only session ids, so a panic elsewhere must not wedge every later
/// compaction.
fn lock_slots(runtime: &OxAgentRuntime) -> std::sync::MutexGuard<'_, HashSet<String>> {
    runtime
        .compaction_slots()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True while a compaction is running for `session_id` — the read half of the
/// guard, served by the gateway on `GET /sessions/:id/context` so every client
/// surface reads one truth instead of keeping its own optimistic flag.
pub fn compaction_in_flight(runtime: &OxAgentRuntime, session_id: &str) -> bool {
    lock_slots(runtime).contains(session_id)
}

/// A claimed compaction slot, released when the compaction returns — on the
/// happy path, on an early `?`, and on a panic alike. It holds the runtime so
/// the release lands in the registry the claim came from.
struct CompactionSlot<'a> {
    runtime: &'a OxAgentRuntime,
    session_id: String,
}

impl Drop for CompactionSlot<'_> {
    fn drop(&mut self) {
        lock_slots(self.runtime).remove(&self.session_id);
    }
}

/// Claim this session's compaction slot, or refuse while one is in flight.
///
/// Refused rather than queued: a queued second compaction would summarize the
/// same history again — a second provider call and a second pinned checkpoint
/// for one operator intent — and the caller could not tell its work was a
/// no-op. The "already active" wording is what maps this refusal to HTTP 409
/// (gateway `infer_error_status`), the same conflict a second concurrent send
/// gets, so a client reads both as "wait for the work in flight".
fn acquire_compaction_slot<'a>(
    runtime: &'a OxAgentRuntime,
    session_id: &str,
) -> Result<CompactionSlot<'a>> {
    let claimed = lock_slots(runtime).insert(session_id.to_string());
    if !claimed {
        anyhow::bail!(
            "A compaction is already active for session '{session_id}' — wait for it to land."
        );
    }
    Ok(CompactionSlot {
        runtime,
        session_id: session_id.to_string(),
    })
}

/// The strategy's receipt wording, shared by the `/compact` reply and the
/// persisted receipt row so the two cannot name different strategies.
fn strategy_label(strategy: config::CompactionStrategy) -> &'static str {
    match strategy {
        config::CompactionStrategy::Llm => "llm summary",
        config::CompactionStrategy::Preview => "preview digest",
        config::CompactionStrategy::Archive => "context archive",
    }
}

/// The transport-neutral core of the operator-triggered Compact action (the
/// gateway's `POST /sessions/:id/compact` endpoint and the `/compact` command
/// both call this): window the recent `protect_last_n` messages, summarize the
/// older prefix with the configured strategy (LLM with preview-digest
/// fallback), record the durable checkpoint, and pin the pre-v34 cursor for
/// older readers.
///
/// Two contracts ride on top of the summary:
///
/// - **One compaction per session at a time.** The slot is claimed here and
///   released on return, so a second concurrent call is refused (409) instead
///   of summarizing the same history twice. Different sessions never block
///   each other.
/// - **The receipt row.** A landed compaction appends one system row naming
///   what happened, written HERE rather than by a caller so the typed command,
///   the board's button, and a goal-boundary compaction all leave the identical
///   durable trace. `build_context` filters that row back out of the prompt
///   (`shared::compaction::is_compaction_receipt`): it records a change to the
///   context, so replaying it would be meta-noise riding the cached prefix.
pub async fn compact_session(
    runtime: &OxAgentRuntime,
    session_id: &String,
) -> Result<CompactOutcome> {
    let _slot = acquire_compaction_slot(runtime, session_id)?;
    let generation = runtime.generation();
    let loop_config = &generation.config.agent.loop_config;
    let sessions = runtime.sessions();

    let context_agent = context_agent_for_session(runtime, session_id).await?;
    let (mut agent_name, before) = generation
        .agents
        .inspect_context(session_id, "", context_agent.as_deref())
        .await?;
    let before_tokens = before.total_estimated_tokens;
    // The resolved denominators for THIS session's agent (profile override →
    // model catalog → global default) — the same numbers the meter shows.
    let context_window_tokens = before.context_window_tokens;
    let budget_tokens = before.budget_tokens;

    let window = loop_config.protect_last_n.max(1);
    let strategy = loop_config.compaction_strategy;
    // The outcome reports the strategy that actually produced the summary:
    // when the summarizer call fails (an older prefix larger than the
    // summarizer's own window 400s like any other request) the digest
    // fallback runs, and a receipt reading "llm summary" over a digest row
    // would misstate what the checkpoint carries.
    let mut effective_strategy = strategy;
    let full_history = sessions.history(session_id).await;
    let total = full_history.len();
    let retained_tail = sessions.history_window(session_id, window).await;

    let summary = match strategy {
        config::CompactionStrategy::Llm => {
            match generation
                .agents
                .summarize_history(session_id, window, context_agent.as_deref())
                .await
            {
                // Report the agent that ACTUALLY summarized, not the session's
                // resolved chat agent — the two resolve through the same
                // selector today, but the reporting field must stay truthful
                // if that ever diverges (e2e audit F-E2E-2 residual: a
                // compact response once named an agent the session had
                // never pinned).
                Ok((summarizer, summary)) => {
                    if summarizer.is_some() {
                        agent_name = summarizer;
                    }
                    summary
                }
                Err(error) => {
                    tracing::warn!(%error, %session_id, "manual LLM compaction failed; using preview digest");
                    effective_strategy = config::CompactionStrategy::Preview;
                    sessions.history_summary(session_id, window).await
                }
            }
        }
        config::CompactionStrategy::Preview => sessions.history_summary(session_id, window).await,
        config::CompactionStrategy::Archive => {
            let (summary, archive_written) = generation
                .agents
                .archive_history(session_id, window, context_agent.as_deref())
                .await?;
            // The receipt names the strategy that actually produced the
            // summary: a failed archive write degrades to the preview digest
            // inside `archive_history`, and "context archive" over a digest
            // row would misstate what the checkpoint carries. The empty
            // summary is the nothing-to-shed case, not a degradation.
            if !archive_written && !summary.is_empty() {
                effective_strategy = config::CompactionStrategy::Preview;
            }
            summary
        }
    };

    // Fallback basis for `after_tokens` below (used only when the
    // post-compaction read fails): the raw-content estimate of the prefix
    // the summary replaced.
    let older_tokens: usize = full_history[..total.saturating_sub(window)]
        .iter()
        .map(|message| shared::tokens::estimate_text_tokens(&message.content))
        .sum();

    // Persist the actual context projection as the primary checkpoint. It
    // carries cumulative file/tool facts and the retained tail through future
    // compactions; the old metadata cursor remains only for older readers.
    let older = if total > window {
        full_history[..total - window].to_vec()
    } else {
        Vec::new()
    };
    let details = shared::compaction::collect_checkpoint_details(&older);
    let checkpoint_id = Uuid::new_v4().to_string();
    let checkpoint = ContextCheckpoint {
        checkpoint_id: checkpoint_id.clone(),
        session_id: session_id.to_string(),
        source_message_count: total,
        summary: summary.clone(),
        retained_tail,
        details: details.clone(),
        tokens_before: full_history
            .iter()
            .map(|m| shared::tokens::estimate_text_tokens(&m.content))
            .sum::<usize>(),
        model_context_window: loop_config.context_window_tokens,
        created_at: chrono::Utc::now(),
    };
    sessions.record_context_checkpoint(checkpoint).await?;

    // Mirror the audit record so compaction analytics classify the operator
    // path. Best-effort: a
    // persistence failure must not fail the compaction itself.
    let summary_record = memory::AgentCompressedSummaryRecord {
        summary_id: Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        original_message_count: total,
        protected_message_count: window,
        summary: summary.clone(),
        created_at: chrono::Utc::now(),
        reason: memory::CompactionReason::Operator,
    };
    if let Err(error) = sessions
        .record_agent_compressed_summary(summary_record)
        .await
    {
        tracing::warn!(%error, %session_id, "Failed to persist operator compaction audit record");
    }

    let cursor = CompactionCursor {
        window,
        summarized_up_to: total,
        summary: summary.clone(),
        compacted_at: chrono::Utc::now().to_rfc3339(),
    };
    sessions
        .update_metadata(session_id, |meta| {
            meta.metadata.insert(
                SESSION_COMPACTION_KEY.to_string(),
                serde_json::to_value(&cursor).unwrap_or(serde_json::Value::Null),
            );
        })
        .await?;

    // `after_tokens` answers "how much context is left" and shares
    // `before_tokens`' basis: the assembled estimate off `inspect_context`.
    // The just-written checkpoint pins the compacted window, so this read
    // returns exactly what the next meter poll will show — the receipt and
    // the meter cannot disagree. The delta arithmetic (assembled-before
    // minus raw-content-older plus summary) mixes estimator bases and can
    // report summary-only totals, so it survives only as the fallback for a
    // failed read.
    let after_tokens = match generation
        .agents
        .inspect_context(session_id, "", context_agent.as_deref())
        .await
    {
        Ok((_, report)) => report.total_estimated_tokens,
        Err(error) => {
            tracing::warn!(
                %error,
                %session_id,
                "post-compaction context read failed; reporting the delta arithmetic"
            );
            before_tokens.saturating_sub(older_tokens)
                + shared::tokens::estimate_text_tokens(&summary)
        }
    };

    let outcome = CompactOutcome {
        agent: agent_name,
        strategy: effective_strategy,
        before_tokens,
        after_tokens,
        context_window_tokens,
        budget_tokens,
        window_messages: window,
        summarized_messages: total.saturating_sub(window),
        summary_chars: summary.len(),
        checkpoint_id,
        read_files: details.read_files.len(),
        modified_files: details.modified_files.len(),
    };

    // The durable trace, appended after the checkpoint pin so it sits past the
    // cursor rather than inside the prefix it just summarized.
    runtime
        .sessions()
        .append_message(session_id, Message::system(receipt_text(&outcome)))
        .await;

    Ok(outcome)
}

#[cfg(test)]
mod catalog_tests {
    //! Standing surface equation for the slash catalog (release-readiness
    //! Loop): the commands the dispatcher handles, the commands
    //! `help_text()` advertises, and the commands AGENTS.md documents must be
    //! the same set. The desktop autocomplete half is pinned separately by
    //! `catalog_matches_help_command_set`; the CLI half by the cli crate's
    //! `agents_md_documents_the_cli_slash_family` test.

    use std::collections::BTreeSet;

    /// The deep-dive doc carries the slash table (moved out of AGENTS.md by
    /// the 21 KB trim); the parity pin follows it.
    const CATALOG_MD: &str = include_str!("../../../docs/runtime-contracts.md");
    const SOURCE: &str = include_str!("slash.rs");

    /// Commands the dispatcher handles: every `"/cmd" =>` match arm.
    fn dispatch_commands() -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for line in SOURCE.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("\"/") {
                if let Some((cmd, after)) = rest.split_once('"') {
                    if after.trim_start().starts_with("=>") {
                        set.insert(format!("/{cmd}"));
                    }
                }
            }
        }
        set
    }

    /// Commands the live catalog advertises (parsed from the real output, not
    /// the source literal, so a wording change can't hide a missing entry).
    fn help_commands() -> BTreeSet<String> {
        super::help_text()
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start();
                let rest = trimmed.strip_prefix('/')?;
                let word = rest.split([' ', '(']).next()?;
                (!word.is_empty()).then(|| format!("/{word}"))
            })
            .collect()
    }

    /// Commands AGENTS.md's slash table documents: rows whose first cell is a
    /// backticked `/cmd …` (the leading slash in the prefix is the
    /// discriminator — no other AGENTS.md table row starts that way).
    fn catalog_md_commands() -> BTreeSet<String> {
        CATALOG_MD
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start();
                let rest = trimmed.strip_prefix("| `/")?;
                let word = rest.split(['`', ' ']).next()?;
                Some(format!("/{word}"))
            })
            .collect()
    }

    fn diff(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Vec<String> {
        a.difference(b).cloned().collect()
    }

    #[test]
    fn slash_catalog_is_the_same_set_on_all_three_surfaces() {
        let dispatch = dispatch_commands();
        let help = help_commands();
        let agents = catalog_md_commands();
        assert!(
            !dispatch.is_empty(),
            "dispatch extraction found no commands — the parser in this test is broken"
        );
        assert!(!help.is_empty(), "help_text advertised no commands");
        assert!(
            !agents.is_empty(),
            "runtime-contracts slash table parse found no rows — the parser in this test is broken"
        );

        let dispatch_minus_help = diff(&dispatch, &help);
        let help_minus_dispatch = diff(&help, &dispatch);
        assert!(
            dispatch_minus_help.is_empty() && help_minus_dispatch.is_empty(),
            "dispatch ↔ help_text drift — every handled command must be advertised and vice versa.\n  handled but not advertised: {dispatch_minus_help:?}\n  advertised but not handled: {help_minus_dispatch:?}"
        );

        let help_minus_agents = diff(&help, &agents);
        let agents_minus_help = diff(&agents, &help);
        assert!(
            help_minus_agents.is_empty() && agents_minus_help.is_empty(),
            "slash catalog ↔ runtime-contracts drift — update the docs slash table in the same change as the dispatcher.\n  handled but not documented: {help_minus_agents:?}\n  documented but not handled: {agents_minus_help:?}"
        );
    }
}

#[cfg(test)]
mod tests;
