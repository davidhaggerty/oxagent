//! Run-scoped activity emitter and bounded tool-arg summaries.
//!
//! [`ActivityEmitter`] owns a per-run sequence counter and the run identity
//! (session, run, optional parent/swarm context). It is threaded *as a
//! parameter* through the streaming runner — never stored on the shared
//! [`Agent`](crate::types::Agent) — so two concurrent runs on the same pooled
//! agent can't overwrite each other's sink.
//!
//! When the sink is `None` (non-streaming path, swarm children today, unit
//! tests), [`ActivityEmitter::none`] returns a no-op emitter whose
//! [`emit`](ActivityEmitter::emit) returns immediately without allocating the
//! event. That keeps the non-streaming loop zero-cost while letting the same
//! loop code drive both paths.
//!
//! [`summarize`] builds host-generated, bounded, non-secret summaries of tool
//! calls. It never copies arbitrary tool arguments or secrets — only path
//! fragments, operation kinds, and (for `process_exec`) a shell-quoted
//! command preview built from the explicit `command` + `args` fields.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Utc;
use serde_json::Value;
use shared::activity::{AgentActivity, AgentActivityEvent, AGENT_ACTIVITY_SCHEMA_VERSION};

/// Callback invoked on each activity event. Set per-run (not per-Agent) so
/// concurrent sessions route to their own channels.
pub type ActivitySink = Arc<dyn Fn(AgentActivityEvent) + Send + Sync>;

/// A sink that drops every event — for streaming turns with no live
/// subscriber. Benchmark cells consume the provider stream exactly like chat
/// but publish their frames through the OxLoop event sink, not the chat
/// activity rail.
pub fn noop_activity_sink() -> ActivitySink {
    Arc::new(|_: AgentActivityEvent| {})
}

/// Run identity stamped onto every emitted event. Cloned cheaply into the
/// emitter; the swarm fields are `None` for a top-level run.
///
/// Identity strings are `Arc<str>` so cloning them into each emitted event (one
/// per token on the streaming hot path) is a refcount bump, not an allocation.
#[derive(Debug, Clone, Default)]
pub struct ActivityContext {
    pub session_id: Arc<str>,
    pub run_id: Arc<str>,
    pub parent_session_id: Option<Arc<str>>,
    pub swarm: Option<shared::activity::SwarmChildRef>,
}

/// Owns the per-run sequence counter + identity + optional sink. Cloned into
/// spawned child tasks (e.g. parallel tool execution) so they share one
/// monotonic counter.
#[derive(Clone)]
pub struct ActivityEmitter {
    sink: Option<ActivitySink>,
    seq: Arc<AtomicU64>,
    ctx: ActivityContext,
    transcript_attempt: Arc<AtomicU64>,
}

impl std::fmt::Debug for ActivityEmitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityEmitter")
            .field("has_sink", &self.sink.is_some())
            .field("seq", &self.seq.load(Ordering::Relaxed))
            .field("session_id", &self.ctx.session_id)
            .field("run_id", &self.ctx.run_id)
            .finish()
    }
}

impl ActivityEmitter {
    /// A no-op emitter for paths with no live subscriber (non-streaming loop,
    /// swarm children, unit tests). [`emit`](Self::emit) is zero-cost.
    pub fn none() -> Self {
        Self {
            sink: None,
            seq: Arc::new(AtomicU64::new(0)),
            transcript_attempt: Arc::new(AtomicU64::new(0)),
            ctx: ActivityContext::default(),
        }
    }

    /// A live emitter writing to `sink`. `ctx` carries the run identity.
    pub fn new(sink: ActivitySink, ctx: ActivityContext) -> Self {
        Self {
            sink: Some(sink),
            seq: Arc::new(AtomicU64::new(0)),
            transcript_attempt: Arc::new(AtomicU64::new(0)),
            ctx,
        }
    }

    /// Clone this emitter's sink and sequence counter into a new emitter with a
    /// different context (e.g. stamping the correct session/run id once known).
    /// The sequence counter is shared (Arc), so both emitters advance the same
    /// monotonic counter.
    pub fn with_context(&self, ctx: ActivityContext) -> Self {
        Self {
            sink: self.sink.clone(),
            seq: Arc::clone(&self.seq),
            transcript_attempt: Arc::clone(&self.transcript_attempt),
            ctx,
        }
    }

    /// Bind the resolved run identity without discarding its delegation ancestry.
    pub(crate) fn bind_run(&self, session_id: Arc<str>, run_id: Arc<str>) -> Self {
        self.with_context(ActivityContext {
            session_id,
            run_id,
            ..self.ctx.clone()
        })
    }

    pub(crate) fn begin_transcript_attempt(&self) {
        self.transcript_attempt.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether this emitter has a live sink (for conditional logic in callers).
    pub fn has_sink(&self) -> bool {
        self.sink.is_some()
    }

    /// Emit one activity milestone. No-op when the sink is `None`.
    pub fn emit(&self, activity: AgentActivity) {
        let Some(sink) = self.sink.as_ref() else {
            return;
        };
        let durable = activity.durable();
        let event = AgentActivityEvent {
            transcript_attempt: match self.transcript_attempt.load(Ordering::Relaxed) {
                0 => None,
                attempt => Some(attempt),
            },
            schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: self.seq.fetch_add(1, Ordering::Relaxed),
            session_id: self.ctx.session_id.clone(),
            run_id: self.ctx.run_id.clone(),
            parent_session_id: self.ctx.parent_session_id.clone(),
            swarm: self.ctx.swarm.clone(),
            timestamp: Utc::now(),
            activity,
            durable,
        };
        sink(event);
    }
}

/// Build a bounded, non-secret summary of a tool call for the live activity
/// rail.
///
/// Only the builtin tool shapes are summarized concretely; unknown tools get
/// `Running <name>`. Summaries are path/operation/command only — file contents,
/// search results, and arbitrary argument values are never copied in.
pub(crate) fn summarize(tool_name: &str, args: &Value) -> String {
    match tool_name {
        "read" => summarize_read(args),
        "grep" => summarize_grep(args),
        "glob" => summarize_glob(args),
        "workspace_patch" => summarize_patch(args),
        "apply_patch" => "Applying patch".to_string(),
        "process_exec" => summarize_exec(args),
        "skill_load" => summarize_skill_load(args),
        "delegate" | "swarm_investigate" | "swarm_spawn" => summarize_swarm(args),
        _ => format!("Running {tool_name}"),
    }
}

fn summarize_read(args: &Value) -> String {
    let path = args.get("path").and_then(Value::as_str).unwrap_or("file");
    format!("Reading {}", shorten_owned(path))
}

fn summarize_grep(args: &Value) -> String {
    let query = args.get("query").and_then(Value::as_str).unwrap_or("");
    format!("Searching for {}", truncate(query, 60))
}

fn summarize_glob(args: &Value) -> String {
    let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("*");
    format!("Finding {}", shorten_owned(pattern))
}

fn summarize_patch(args: &Value) -> String {
    // workspace_patch args carry `operations: [{ summary, ... }]` when the
    // tool produced prepared mutations; fall back to a generic label.
    if let Some(ops) = args.get("operations").and_then(Value::as_array) {
        if ops.is_empty() {
            return "Patching workspace".to_string();
        }
        if ops.len() == 1 {
            let s = ops[0]
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("patch");
            return capitalize(s);
        }
        return format!("Updating {} files", ops.len());
    }
    "Patching workspace".to_string()
}

fn summarize_exec(args: &Value) -> String {
    let command = args.get("command").and_then(Value::as_str).unwrap_or("");
    let command_args = args
        .get("args")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(shell_quote_arg)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let preview = std::iter::once(command.to_string())
        .chain(command_args)
        .collect::<Vec<_>>()
        .join(" ");
    truncate(preview.trim(), 120)
}

fn summarize_skill_load(args: &Value) -> String {
    let name = args.get("name").and_then(Value::as_str).unwrap_or("skill");
    format!("Loading skill {}", shorten_owned(name))
}

fn summarize_swarm(args: &Value) -> String {
    // `swarm_spawn` carries `tasks: [...]`. The `delegate` /
    // `swarm_investigate` arms above are kept for forward-compat with the
    // alias redirect (models sometimes emit the pre-Phase-2 names), but both
    // resolve to `swarm_spawn` and carry `tasks`. Count them for the summary.
    let n = args
        .get("tasks")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or_else(|| {
            args.get("task")
                .and_then(Value::as_str)
                .map(|_| 1)
                .unwrap_or(0)
        });
    if n == 0 {
        "Spawning Small Brains".to_string()
    } else if n == 1 {
        "Spawning 1 Small Brain".to_string()
    } else {
        format!("Spawning {n} Small Brains")
    }
}

/// Quote a single shell arg the same way the `process_exec` tool does, so the
/// preview matches what the approval card would show. Inline copy (the
/// canonical `shell_quote_arg` is private to `tools::builtin` and the agent
/// crate is a leaf).
fn shell_quote_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '='))
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\"'\"'"))
}

/// Return the last up-to-3 segments of a path so a deep path stays scannable
/// in the activity rail. Owned because the re-joined tail may not exist as a
/// contiguous slice in the input.
fn shorten_owned(path: &str) -> String {
    const MAX_SEGMENTS: usize = 3;
    let segs: Vec<&str> = path.split('/').collect();
    if segs.len() <= MAX_SEGMENTS {
        return path.to_string();
    }
    let tail = &segs[segs.len() - MAX_SEGMENTS..];
    tail.join("/")
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    #[test]
    fn sequence_is_monotonic_across_emits() {
        let captured: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let cap = Arc::clone(&captured);
        let sink: ActivitySink = Arc::new(move |ev| {
            cap.lock().unwrap().push(ev.sequence);
        });
        let e = ActivityEmitter::new(
            sink,
            ActivityContext {
                session_id: "s".into(),
                run_id: "r".into(),
                ..Default::default()
            },
        );
        e.emit(AgentActivity::RunStarted { label: "a".into() });
        e.emit(AgentActivity::ContentDelta {
            delta: "x".into(),
            accumulated: "x".into(),
            accumulated_truncated: false,
            delta_only: false,
        });
        e.emit(AgentActivity::RunCompleted {
            status: "completed".into(),
            content: "x".into(),
            reasoning: None,
            error: None,
        });
        let seqs = captured.lock().unwrap();
        assert_eq!(*seqs, vec![0, 1, 2]);
    }

    #[test]
    fn shared_counter_across_clones() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let cap = Arc::clone(&captured);
        let sink: ActivitySink = Arc::new(move |ev| {
            cap.lock().unwrap().push(ev.sequence);
        });
        let e = ActivityEmitter::new(
            sink,
            ActivityContext {
                session_id: "s".into(),
                run_id: "r".into(),
                ..Default::default()
            },
        );
        let e2 = e.clone();
        e.emit(AgentActivity::Status {
            phase: "thinking".into(),
            message: "m".into(),
        });
        e2.emit(AgentActivity::Status {
            phase: "thinking".into(),
            message: "m".into(),
        });
        let seqs = captured.lock().unwrap();
        assert_eq!(*seqs, vec![0, 1], "clones share the counter");
    }

    #[test]
    fn ctx_is_stamped_on_every_event() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let cap = Arc::clone(&captured);
        let sink: ActivitySink = Arc::new(move |ev| {
            cap.lock().unwrap().push(ev);
        });
        let e = ActivityEmitter::new(
            sink,
            ActivityContext {
                session_id: "child-1".into(),
                run_id: "r1".into(),
                parent_session_id: Some("big-brain".into()),
                swarm: Some(shared::activity::SwarmChildRef {
                    swarm_run_id: "swarm-1".into(),
                    wave_index: 1,
                    child_index: 2,
                    worker_slot: 2,
                    profile_id: "grug".into(),
                }),
            },
        );
        e.bind_run("resolved-child".into(), "resolved-run".into())
            .emit(AgentActivity::RunStarted { label: "x".into() });
        let ev = captured.lock().unwrap()[0].clone();
        assert_eq!(ev.session_id.as_ref(), "resolved-child");
        assert_eq!(ev.run_id.as_ref(), "resolved-run");
        assert_eq!(ev.parent_session_id.as_deref(), Some("big-brain"));
        let swarm = ev.swarm.expect("swarm ref stamped");
        assert_eq!(swarm.child_index, 2);
    }

    #[test]
    fn durable_flag_set_from_variant() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let cap = Arc::clone(&captured);
        let sink: ActivitySink = Arc::new(move |ev| {
            cap.lock().unwrap().push(ev);
        });
        let e = ActivityEmitter::new(
            sink,
            ActivityContext {
                session_id: "s".into(),
                run_id: "r".into(),
                ..Default::default()
            },
        );
        e.emit(AgentActivity::RunStarted { label: "".into() });
        e.emit(AgentActivity::ContentDelta {
            delta: "".into(),
            accumulated: "".into(),
            accumulated_truncated: false,
            delta_only: false,
        });
        e.emit(AgentActivity::ToolStarted {
            tool_call_id: "".into(),
            tool_name: "".into(),
            summary: "".into(),
            arguments_json: None,
        });
        let evs = captured.lock().unwrap();
        assert!(evs[0].durable, "RunStarted durable");
        assert!(!evs[1].durable, "ContentDelta transient");
        assert!(evs[2].durable, "ToolStarted durable");
    }

    // ── summarize() ──

    #[test]
    fn summarize_read_uses_path() {
        assert_eq!(
            summarize("read", &json!({"path": "src/lib.rs"})),
            "Reading src/lib.rs"
        );
    }

    #[test]
    fn summarize_glob_shortens_pattern() {
        let s = summarize("glob", &json!({"pattern": "crates/agent/src/**/*.rs"}));
        assert!(s.starts_with("Finding "), "{s}");
        assert!(s.ends_with("src/**/*.rs"), "{s}");
    }

    #[test]
    fn summarize_grep_truncates_query() {
        let q = "x".repeat(200);
        let s = summarize("grep", &json!({"query": q}));
        assert!(s.starts_with("Searching for "));
        assert!(s.ends_with('…'));
        assert!(s.chars().count() < 80);
    }

    #[test]
    fn summarize_patch_single_op_capitalizes_summary() {
        let s = summarize(
            "workspace_patch",
            &json!({"operations": [{"summary": "create src/foo.rs"}]}),
        );
        assert_eq!(s, "Create src/foo.rs");
    }

    #[test]
    fn summarize_patch_multi_op_counts_files() {
        let s = summarize(
            "workspace_patch",
            &json!({"operations": [{"summary": "a"}, {"summary": "b"}]}),
        );
        assert_eq!(s, "Updating 2 files");
    }

    #[test]
    fn summarize_exec_quotes_args() {
        let s = summarize(
            "process_exec",
            &json!({"command": "rg", "args": ["foo bar", "src"]}),
        );
        assert_eq!(s, "rg 'foo bar' src");
    }

    #[test]
    fn summarize_exec_truncates_long_command() {
        let long = "x".repeat(200);
        let s = summarize("process_exec", &json!({"command": long}));
        assert!(s.ends_with('…'));
        assert!(s.chars().count() <= 120);
    }

    #[test]
    fn summarize_swarm_investigate_counts_tasks() {
        let s = summarize("swarm_investigate", &json!({"tasks": ["a", "b", "c", "d"]}));
        assert_eq!(s, "Spawning 4 Small Brains");
    }

    #[test]
    fn summarize_swarm_delegate_single_task() {
        let s = summarize("delegate", &json!({"task": "do it"}));
        assert_eq!(s, "Spawning 1 Small Brain");
    }

    #[test]
    fn summarize_unknown_tool_generic() {
        assert_eq!(summarize("frobnicate", &json!({})), "Running frobnicate");
    }

    #[test]
    fn shell_quote_matches_process_exec_shape() {
        // Alphanumeric + safe punctuation is unquoted.
        assert_eq!(shell_quote_arg("src/lib.rs"), "src/lib.rs");
        assert_eq!(shell_quote_arg("--flag=1"), "--flag=1");
        // Whitespace / shell metachars get single-quoted.
        assert_eq!(shell_quote_arg("foo bar"), "'foo bar'");
        assert_eq!(shell_quote_arg(""), "''");
        // Embedded single quote is escaped the POSIX way.
        assert_eq!(shell_quote_arg("it's"), "'it'\"'\"'s'");
    }
}
