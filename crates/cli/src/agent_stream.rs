//! Live streaming renderer for CLI agent turns.
//!
//! Parity target: stream answer deltas live instead of
//! blocking silently for the duration of a turn. [`stream_agent_turn`] runs
//! one agent turn through the same `process_message_streaming_*` path the
//! gateway's SSE endpoint uses, and renders each activity as it arrives:
//!
//! - **Answer text** (`ContentDelta`) streams to **stdout**, so piping
//!   `oxagent agent --message … > out.md` captures exactly the answer — the
//!   same payload/stdout split as before, just incremental.
//! - **Run progress** (tool calls, status lines, thinking indicator, token
//!   counts, swarm-child prefixes) goes to **stderr** — the classic
//!   "payload on stdout, progress on stderr" convention, and the same split
//!   the desktop makes between chat content and activity cards.
//!
//! Ctrl-C cancels the in-flight turn through the run's `CancellationToken`
//! (the OxLoop gates on it between iterations, so the run finalizes as
//! cancelled and the session stays consistent); a second Ctrl-C force-quits.
//! The handler exits when the turn finishes, so it never lingers into the
//! next REPL turn.

use std::io::IsTerminal;
use std::io::Write;
use std::sync::{Arc, Mutex};

use shared::activity::{AgentActivity, AgentActivityEvent};
use tokio_util::sync::CancellationToken;

/// Color/dim variants that key off *stderr*'s terminal status: progress lines
/// render on stderr, so when stdout is piped (`oxagent agent --message … >
/// out.md`) the live progress keeps its colors while the answer stays plain.
fn stderr_color_enabled() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stderr().is_terminal()
}

fn dim_err(text: &str) -> String {
    if stderr_color_enabled() {
        nu_ansi_term::Color::DarkGray.paint(text).to_string()
    } else {
        text.to_string()
    }
}

fn paint_err(color: nu_ansi_term::Color, text: &str) -> String {
    if stderr_color_enabled() {
        color.paint(text).to_string()
    } else {
        text.to_string()
    }
}

fn paint_err_bold(color: nu_ansi_term::Color, text: &str) -> String {
    if stderr_color_enabled() {
        nu_ansi_term::Style::new()
            .fg(color)
            .bold()
            .paint(text)
            .to_string()
    } else {
        text.to_string()
    }
}

/// Framing context for the printer — controls whether a leading blank line
/// separates the streamed answer from earlier output (single-shot mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLabel {
    /// `oxagent agent --message …` single-shot mode.
    Single,
    /// REPL mode.
    Repl,
}

/// Renders a run's activity events as they arrive. Owned by the CLI turn
/// (behind a mutex inside the activity sink), never shared across runs.
/// Writes are injected so tests can capture output.
pub struct AgentRunPrinter<'a> {
    label: RunLabel,
    out: Box<dyn Write + Send + 'a>,
    err: Box<dyn Write + Send + 'a>,
    /// Whether the first `ReasoningDelta` has been collapsed into a one-shot
    /// "thinking…" line (DeepSeek emits long reasoning traces; the CLI keeps
    /// them out of the way and only streams the answer).
    thinking_shown: bool,
    /// Whether a context-compression notice was emitted.
    compressed_shown: bool,
    /// Whether any content has been streamed (drives the leading blank line).
    content_started: bool,
    /// Whether the last streamed content ended with a newline (drives the
    /// trailing newline before the next stderr line).
    content_ends_with_newline: bool,
}

impl AgentRunPrinter<'static> {
    pub fn new(label: RunLabel) -> Self {
        Self::with_output(
            label,
            Box::new(std::io::stdout()),
            Box::new(std::io::stderr()),
        )
    }
}

impl<'a> AgentRunPrinter<'a> {
    /// Wire the printer to caller-owned output streams. Production uses the
    /// process stdout/stderr via [`new`](AgentRunPrinter::new); tests inject
    /// captured buffers.
    fn with_output(
        label: RunLabel,
        out: Box<dyn Write + Send + 'a>,
        err: Box<dyn Write + Send + 'a>,
    ) -> Self {
        Self {
            label,
            out,
            err,
            thinking_shown: false,
            compressed_shown: false,
            content_started: false,
            content_ends_with_newline: true,
        }
    }

    /// True when the streamed answer needs a trailing newline before the
    /// next stderr line lands on the terminal.
    pub fn needs_trailing_newline(&self) -> bool {
        self.content_started && !self.content_ends_with_newline
    }

    /// Render one activity event. Answer deltas go to stdout; everything
    /// else is progress on stderr. Swarm-child events are prefixed with the
    /// child's profile id so a delegated wave reads as a fan-out of workers.
    pub fn handle(&mut self, event: &AgentActivityEvent) {
        let prefix = event
            .swarm
            .as_ref()
            .map(|s| format!("[{}] ", s.profile_id))
            .unwrap_or_default();
        match &event.activity {
            AgentActivity::RunStarted { label } => {
                let _ = writeln!(self.err, "{}· {}", prefix, dim_err(label));
            }
            AgentActivity::Status { message, .. } => {
                if !message.is_empty() {
                    let _ = writeln!(self.err, "{}· {}", prefix, dim_err(message));
                }
            }
            AgentActivity::ToolStarted { summary, .. } => {
                let _ = writeln!(self.err, "{}⚙ {}", prefix, dim_err(summary));
            }
            AgentActivity::ToolCompleted {
                success,
                summary,
                duration_ms,
                ..
            } => {
                if !success {
                    let _ = writeln!(
                        self.err,
                        "{}✗ {} ({})",
                        prefix,
                        paint_err(nu_ansi_term::Color::Red, summary),
                        dim_err(&format!("failed in {duration_ms}ms"))
                    );
                }
            }
            AgentActivity::ApprovalRequested { preview, .. } => {
                let _ = writeln!(
                    self.err,
                    "{}? approval required: {}",
                    prefix,
                    paint_err(nu_ansi_term::Color::Yellow, preview)
                );
            }
            AgentActivity::ApprovalResolved { approved, .. } => {
                if !approved {
                    let _ = writeln!(self.err, "{}✗ approval denied", prefix);
                }
            }
            AgentActivity::RunCompleted { status, error, .. } => {
                if status != "completed" {
                    let _ = writeln!(
                        self.err,
                        "{}✗ run {}: {}",
                        prefix,
                        paint_err(nu_ansi_term::Color::Red, status),
                        error.as_deref().unwrap_or_default()
                    );
                }
            }
            AgentActivity::ReasoningDelta { .. } => {
                if !self.thinking_shown {
                    self.thinking_shown = true;
                    let _ = writeln!(self.err, "{}· thinking…", prefix);
                }
            }
            AgentActivity::ContentDelta { delta, .. } => {
                if delta.is_empty() {
                    return;
                }
                if !self.content_started && self.label == RunLabel::Single {
                    let _ = writeln!(self.out);
                }
                self.content_started = true;
                self.content_ends_with_newline = delta.ends_with('\n');
                let _ = write!(self.out, "{delta}");
                let _ = self.out.flush();
            }
            AgentActivity::ContextPressure { compressed, .. } => {
                if *compressed && !self.compressed_shown {
                    self.compressed_shown = true;
                    let _ = writeln!(
                        self.err,
                        "{}· context compressed — history summarized",
                        prefix
                    );
                }
            }
            AgentActivity::TodosUpdated { todos } => {
                if !todos.is_empty() {
                    let open = todos.iter().filter(|t| t.status != "done").count();
                    let done = todos.len() - open;
                    let _ = writeln!(self.err, "{}· plan: {} open, {} done", prefix, open, done);
                }
            }
            AgentActivity::UsageCaptured {
                total_tokens,
                cache_hit_rate,
                ..
            } => {
                // Per-turn tokens + cache rate on stderr (the live sibling of
                // the run receipt's totals). No money: only the provider knows
                // what it billed, so the line reports what it measured. Cache
                // rate only when the provider reported a breakdown.
                let mut line = format!("· usage: {total_tokens} tokens");
                if let Some(rate) = cache_hit_rate {
                    line.push_str(&format!(" (cache {:.0}%)", rate * 100.0));
                }
                let _ = writeln!(self.err, "{}{}", prefix, dim_err(&line));
            }
            AgentActivity::CanvasUpdated { action, title, .. } => {
                // The CLI has no panel; the tabs still persist (a desktop
                // client opening the session later sees them), so one
                // progress line names the surface.
                let surface = title.clone().unwrap_or_else(|| action.clone());
                let _ = writeln!(self.err, "{}□ canvas: {surface}", prefix);
            }
            AgentActivity::WaveNotePosted {
                seq,
                author,
                message,
                ..
            } => {
                // One line per posted note — inter-agent coordination stays
                // visible in a terminal run the same way the desktop's wave
                // channel feed shows it.
                let _ = writeln!(
                    self.err,
                    "{}✉ wave #{} [{}]: {}",
                    prefix,
                    seq,
                    author,
                    crate::render::truncate_text(message, 120)
                );
            }
            AgentActivity::TranscriptCommitted { .. } => {}
            AgentActivity::StreamWaiting { silent_ms } => {
                // The provider stream is warm but the model is silent (a
                // thinking pause that can run minutes — GLM observed). One
                // dim line per announcement keeps a terminal run honest
                // about the wait instead of reading as a hang; the loop
                // throttles the cadence (first at 15 s, then every 5 s).
                let _ = writeln!(
                    self.err,
                    "{}· waiting on the model — stream alive, silent {}s",
                    prefix,
                    silent_ms / 1000
                );
            }
        }
    }
}

/// Run one agent turn with live rendering. See the module docs for the
/// stdout/stderr split and the Ctrl-C semantics.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_agent_turn(
    agents: &runtime::agent::AgentPool,
    session_id: String,
    message: &str,
    channel: &str,
    user_id: Option<&str>,
    requested: Option<&str>,
    bindings: runtime::agent::RunBindings,
    label: RunLabel,
) -> anyhow::Result<(Option<String>, shared::types::AgentResponse)> {
    let printer = Arc::new(Mutex::new(AgentRunPrinter::new(label)));
    let sink_printer = Arc::clone(&printer);
    let sink: runtime::agent::ActivitySink = Arc::new(move |event| {
        sink_printer.lock().unwrap().handle(&event);
    });

    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    install_agent_cancel_handler(bindings.cancellation.clone(), done_rx);

    let result = agents
        .process_message_streaming_with_bindings(
            session_id.clone(),
            message,
            &[],
            channel,
            user_id,
            requested,
            sink,
            bindings,
            // The CLI stream carries no origin attribution.
            None,
        )
        .await;
    let _ = done_tx.send(());

    // The turn is over: if the last streamed delta didn't end with a newline,
    // emit one so the caller's trailing metadata (token count) doesn't glue
    // itself to the answer on a shared terminal.
    if result.is_ok() {
        let mut guard = printer.lock().unwrap();
        if guard.needs_trailing_newline() {
            let _ = writeln!(guard.out);
        }
    }

    result.map_err(anyhow::Error::from)
}

/// First Ctrl-C cancels the in-flight turn through the run's cancellation
/// token; the OxLoop gates on it between iterations, so the run finalizes as
/// cancelled and the session stays consistent (no wedged "running" row — the
/// same problem the benchmark cancel handler solves for runs). A second
/// Ctrl-C force-quits. The handler exits when the turn completes (`done`),
/// so it never steals a later REPL turn's Ctrl-C.
fn install_agent_cancel_handler(
    cancellation: CancellationToken,
    done: tokio::sync::oneshot::Receiver<()>,
) {
    let mut done = done;
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                eprintln!(
                    "\n{} Ctrl-C received — cancelling turn (press again to force quit)",
                    paint_err(nu_ansi_term::Color::Yellow, "⚠")
                );
                cancellation.cancel();
            }
            _ = &mut done => return,
        }
        // After cancellation, wait for the turn to wrap up; a second Ctrl-C
        // force-quits if the run is genuinely stuck.
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                eprintln!(
                    "\n{} Force-quitting.",
                    paint_err_bold(nu_ansi_term::Color::Red, "✗")
                );
                std::process::exit(130);
            }
            _ = done => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::activity::SwarmChildRef;
    use shared::types::TodoItem;

    fn event(activity: AgentActivity) -> AgentActivityEvent {
        AgentActivityEvent {
            transcript_attempt: None,
            schema_version: 1,
            sequence: 0,
            session_id: "s".into(),
            run_id: "r".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity,
            durable: false,
        }
    }

    fn swarm_event(profile: &str, activity: AgentActivity) -> AgentActivityEvent {
        let mut e = event(activity);
        e.swarm = Some(SwarmChildRef {
            swarm_run_id: "sw".into(),
            wave_index: 1,
            child_index: 1,
            worker_slot: 1,
            profile_id: profile.into(),
        });
        e
    }

    /// Render events through a printer whose out/err are captured buffers,
    /// returning (stdout text, stderr text).
    fn capture(events: &[AgentActivityEvent], label: RunLabel) -> (String, String) {
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        {
            let mut p = AgentRunPrinter::with_output(label, Box::new(&mut out), Box::new(&mut err));
            for e in events {
                p.handle(e);
            }
        } // printer dropped: borrows on the buffers end here
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn content_streams_to_stdout_progress_to_stderr() {
        let (out, err) = capture(
            &[
                event(AgentActivity::ToolStarted {
                    tool_call_id: "c1".into(),
                    tool_name: "read".into(),
                    summary: "Reading src/lib.rs".into(),
                    arguments_json: None,
                }),
                event(AgentActivity::ContentDelta {
                    delta: "Here is the".into(),
                    accumulated: "Here is the".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                }),
                event(AgentActivity::ContentDelta {
                    delta: " answer.\n".into(),
                    accumulated: "Here is the answer.\n".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                }),
            ],
            RunLabel::Repl,
        );
        assert_eq!(out, "Here is the answer.\n");
        assert!(err.contains("⚙ Reading src/lib.rs"), "stderr: {err}");
    }

    #[test]
    fn single_shot_leading_blank_line_matches_old_output_shape() {
        let (out, _) = capture(
            &[event(AgentActivity::ContentDelta {
                delta: "answer".into(),
                accumulated: "answer".into(),
                accumulated_truncated: false,
                delta_only: false,
            })],
            RunLabel::Single,
        );
        assert_eq!(out, "\nanswer");
    }

    #[test]
    fn reasoning_collapses_to_one_thinking_line() {
        let (out, err) = capture(
            &[
                event(AgentActivity::ReasoningDelta {
                    delta: "step 1".into(),
                    accumulated: "step 1".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                    elapsed_ms: None,
                }),
                event(AgentActivity::ReasoningDelta {
                    delta: " step 2".into(),
                    accumulated: "step 1 step 2".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                    elapsed_ms: Some(400),
                }),
                event(AgentActivity::ContentDelta {
                    delta: "done\n".into(),
                    accumulated: "done\n".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                }),
            ],
            RunLabel::Repl,
        );
        assert_eq!(out, "done\n");
        assert_eq!(err.matches("thinking").count(), 1, "stderr: {err}");
    }

    #[test]
    fn failed_tool_and_cancelled_run_report_on_stderr() {
        let (out, err) = capture(
            &[
                event(AgentActivity::ToolCompleted {
                    tool_call_id: "c1".into(),
                    tool_name: "apply_patch".into(),
                    summary: "Applying patch to src/main.rs".into(),
                    success: false,
                    duration_ms: 812,
                    arguments_json: None,
                    error: None,
                    output_preview: None,
                    exit_code: None,
                }),
                event(AgentActivity::RunCompleted {
                    status: "cancelled".into(),
                    content: String::new(),
                    reasoning: None,
                    error: Some("operator cancelled".into()),
                }),
            ],
            RunLabel::Single,
        );
        assert_eq!(out, "");
        assert!(err.contains("failed in 812ms"), "stderr: {err}");
        assert!(
            err.contains("run cancelled: operator cancelled"),
            "stderr: {err}"
        );
    }

    #[test]
    fn completed_run_is_silent_on_stderr() {
        let (out, err) = capture(
            &[event(AgentActivity::RunCompleted {
                status: "completed".into(),
                content: "final".into(),
                reasoning: None,
                error: None,
            })],
            RunLabel::Repl,
        );
        assert_eq!(out, "");
        assert_eq!(err, "");
    }

    #[test]
    fn swarm_child_events_carry_profile_prefix() {
        let (_, err) = capture(
            &[swarm_event(
                "grug-2",
                AgentActivity::ToolStarted {
                    tool_call_id: "c1".into(),
                    tool_name: "read".into(),
                    summary: "Reading src/lib.rs".into(),
                    arguments_json: None,
                },
            )],
            RunLabel::Repl,
        );
        assert!(
            err.contains("[grug-2] ⚙ Reading src/lib.rs"),
            "stderr: {err}"
        );
    }

    #[test]
    fn todos_line_counts_open_and_done() {
        let (out, err) = capture(
            &[event(AgentActivity::TodosUpdated {
                todos: vec![
                    TodoItem {
                        title: "a".into(),
                        status: "done".into(),
                        note: None,
                    },
                    TodoItem {
                        title: "b".into(),
                        status: "pending".into(),
                        note: None,
                    },
                    TodoItem {
                        title: "c".into(),
                        status: "in_progress".into(),
                        note: None,
                    },
                ],
            })],
            RunLabel::Repl,
        );
        assert_eq!(out, "");
        assert!(err.contains("plan: 2 open, 1 done"), "stderr: {err}");
    }

    #[test]
    fn compression_notice_emitted_once() {
        let pressure = |compressed: bool| {
            event(AgentActivity::ContextPressure {
                pressure: 1.05,
                estimated_tokens: 33_000,
                budget_tokens: 32_000,
                compressed,
                window_tokens: None,
            })
        };
        let (_, err) = capture(
            &[pressure(false), pressure(true), pressure(true)],
            RunLabel::Repl,
        );
        assert_eq!(
            err.matches("context compressed").count(),
            1,
            "stderr: {err}"
        );
    }

    #[test]
    fn needs_trailing_newline_tracks_last_delta() {
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let mut p =
            AgentRunPrinter::with_output(RunLabel::Repl, Box::new(&mut out), Box::new(&mut err));
        p.handle(&event(AgentActivity::ContentDelta {
            delta: "no newline".into(),
            accumulated: "no newline".into(),
            accumulated_truncated: false,
            delta_only: false,
        }));
        assert!(p.needs_trailing_newline());
        p.handle(&event(AgentActivity::ContentDelta {
            delta: "\n".into(),
            accumulated: "no newline\n".into(),
            accumulated_truncated: false,
            delta_only: false,
        }));
        assert!(!p.needs_trailing_newline());
    }
}
