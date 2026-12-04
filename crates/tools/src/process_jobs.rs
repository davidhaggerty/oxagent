//! Background process jobs — the session-scoped registry behind
//! `process_exec { background: true }` and `process_control`.
//!
//! A job is a sandboxed child that outlives its tool call: the launch call
//! returns in milliseconds, stdout+stderr stream append to a spool file, and
//! the model collects the result later — `process_control` (status / wait /
//! kill) or a completion notice injected at the next turn boundary. Jobs are
//! session-scoped by construction: a job outlives its *run* (fire the build,
//! end the turn, check the next message) but never its worker unaccounted —
//! the kill-at deadline fires from the per-job watcher, `Drop` for the
//! registry group-kills anything still `Running`, and the runtime's shutdown
//! drain terminates the rest inside the existing window.
//!
//! The registry is in-memory: if the gateway process dies, the deadline and
//! drop-kill die with it and sandboxed children run until they self-exit
//! (design §9 — accepted in v1, documented).

use shared::error::{Error, Result};
use std::collections::{HashMap, VecDeque};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often a job watcher polls for exit, the kill-at deadline, and a kill
/// request. Bounded well under a second: `process_control` kill latency is
/// one poll, and the deadline overshoot is at most one poll.
const WATCH_POLL: Duration = Duration::from_millis(100);

/// How long [`ProcessJobRegistry::kill`] waits for the watcher to observe
/// the kill before returning the (possibly still-running) status: SIGKILL
/// reaps near-instantly, so this only covers scheduling.
const KILL_SETTLE: Duration = Duration::from_secs(2);

/// Prefix for job ids on the wire — `bj_<uuid-short>`, echoing the
/// truncation spool's self-describing dialect.
pub const JOB_ID_PREFIX: &str = "bj_";

/// New job id: `bj_` + 8 hex chars. Collision odds across a session's
/// handful of live jobs are negligible; the registry map would surface any.
pub fn new_job_id() -> String {
    format!(
        "{JOB_ID_PREFIX}{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// Lifecycle of a background job. `Running` → exactly one terminal state;
/// transitions are guarded so a late watcher write can never clobber an
/// observed terminal state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessJobState {
    Running,
    /// Natural exit. `None` when the child died on a signal (code unknown).
    Exited {
        code: Option<i32>,
    },
    /// Killed by `process_control { action: "kill" }` (or a session teardown
    /// kill — the notice flavor distinguishes them).
    Killed,
    /// The kill-at deadline fired.
    Timeout,
    /// The spawn itself failed; the launch call surfaced the error and no
    /// child exists.
    Failed {
        spawn_error: String,
    },
}

impl ProcessJobState {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }

    /// The wire label in `process_control` results and completion notices.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited { .. } => "exited",
            Self::Killed => "killed",
            Self::Timeout => "timeout",
            Self::Failed { .. } => "failed",
        }
    }
}

/// One registry entry. The watcher thread owns the `Child`; everything else
/// lives behind the mutex.
#[derive(Debug, Clone)]
pub struct ProcessJobRecord {
    pub id: String,
    pub session_id: String,
    /// The run that launched the job. A job outlives its run; this is
    /// provenance for events, not a lifecycle link.
    pub run_id: Option<String>,
    pub command: String,
    /// Bounded `command + args` for notices and status lines.
    pub argv_summary: String,
    /// Unix only: the child leads its own process group, so this is both the
    /// leader pid and the group id a kill targets.
    pub process_group_id: Option<i32>,
    /// Workspace-relative spool path — the exact string the model can `read`.
    pub spool_path: String,
    pub spawned_at: chrono::DateTime<chrono::Utc>,
    /// Kill-at deadline (wall clock, for display).
    pub kill_at: chrono::DateTime<chrono::Utc>,
    pub state: ProcessJobState,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The watcher-shared half of a job: the mutable record, the kill request
/// flag `process_control { action: "kill" }` sets, and the delivery mark
/// that suppresses the boundary notice once a control call delivered the
/// terminal state inline.
#[derive(Debug)]
struct JobShared {
    record: Mutex<ProcessJobRecord>,
    kill_requested: AtomicBool,
    /// Set by `wait`/`kill` — a control call that already delivered the
    /// terminal state makes the boundary notice a pure duplicate.
    delivered: AtomicBool,
}

impl JobShared {
    fn status(&self) -> ProcessJobStatus {
        let record = self
            .record
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        ProcessJobStatus::from_record(record)
    }

    /// Set a terminal state if the job is still `Running`; returns whether
    /// the transition landed. `finished_at` stamps now.
    fn finish(&self, state: ProcessJobState) -> bool {
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if record.state.is_terminal() {
            return false;
        }
        record.state = state;
        record.finished_at = Some(chrono::Utc::now());
        true
    }
}

/// The model-facing view `process_control` renders.
#[derive(Debug, Clone)]
pub struct ProcessJobStatus {
    pub id: String,
    pub argv_summary: String,
    pub state: ProcessJobState,
    pub elapsed_seconds: u64,
    /// Seconds until the kill-at deadline; `None` once terminal.
    pub kill_in_seconds: Option<u64>,
    pub spool_path: String,
    pub process_group_id: Option<i32>,
}

impl ProcessJobStatus {
    fn from_record(record: ProcessJobRecord) -> Self {
        let now = chrono::Utc::now();
        let elapsed_seconds =
            u64::try_from((now - record.spawned_at).num_seconds().max(0)).unwrap_or(u64::MAX);
        let kill_in_seconds = match record.state {
            ProcessJobState::Running => {
                Some(u64::try_from((record.kill_at - now).num_seconds().max(0)).unwrap_or(0))
            }
            _ => None,
        };
        Self {
            id: record.id,
            argv_summary: record.argv_summary,
            state: record.state,
            elapsed_seconds,
            kill_in_seconds,
            spool_path: record.spool_path,
            process_group_id: record.process_group_id,
        }
    }

    /// The one-line render shared by `process_control` results and the
    /// boundary completion notice.
    pub fn render_line(&self) -> String {
        let state = match &self.state {
            ProcessJobState::Running => {
                format!(
                    "running, elapsed {}s, kill-at in {}s",
                    self.elapsed_seconds,
                    self.kill_in_seconds.unwrap_or(0)
                )
            }
            ProcessJobState::Exited { code: Some(code) } => {
                format!("exited {code} after {}s", self.elapsed_seconds)
            }
            ProcessJobState::Exited { code: None } => {
                format!("terminated by signal after {}s", self.elapsed_seconds)
            }
            ProcessJobState::Killed => format!("killed after {}s", self.elapsed_seconds),
            ProcessJobState::Timeout => {
                format!("killed at its deadline after {}s", self.elapsed_seconds)
            }
            ProcessJobState::Failed { spawn_error } => format!("failed to spawn: {spawn_error}"),
        };
        format!("Job {} ({}): {state}.", self.id, self.argv_summary)
    }
}

/// The terminal-state fact a boundary drain turns into an injected note and
/// an `oxloop.process.job.*` event.
#[derive(Debug, Clone)]
pub struct JobNotice {
    pub job_id: String,
    pub run_id: Option<String>,
    pub status: ProcessJobStatus,
    /// True when the job was killed by a session teardown (worker drop /
    /// shutdown drain) rather than a model kill, deadline, or natural exit.
    pub reaped: bool,
}

#[derive(Debug)]
struct RegistryInner {
    jobs: Mutex<HashMap<String, Arc<JobShared>>>,
    notices: Mutex<VecDeque<JobNotice>>,
}

/// Per-session registry of background jobs. `Clone` shares one registry;
/// dropping the LAST handle would never fire while a watcher holds its job's
/// `Arc<JobShared>` — so the kill-on-drop contract lives on the *outer*
/// struct, which the session's agent map holds exclusively and watchers
/// never touch.
#[derive(Clone, Debug)]
pub struct ProcessJobRegistry {
    inner: Arc<RegistryInner>,
}

impl Default for ProcessJobRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessJobRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                jobs: Mutex::new(HashMap::new()),
                notices: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Register a freshly spawned child and start its watcher. `kill_instant`
    /// is the monotone kill-at deadline; the record's wall-clock `kill_at`
    /// (display only) is derived from it. Enforces the session's live-job
    /// cap: an over-cap registration kills the just-spawned child and
    /// errors, naming the cap and the oldest live job — kill-then-relaunch
    /// is the model's move.
    pub fn register(
        &self,
        mut record: ProcessJobRecord,
        cap: usize,
        child: Child,
        scratch: tempfile::TempDir,
        kill_instant: std::time::Instant,
    ) -> Result<()> {
        let mut jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let live = jobs
            .values()
            .filter(|job| {
                !job.record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .state
                    .is_terminal()
            })
            .count();
        if live >= cap {
            let oldest_live = jobs
                .values()
                .filter_map(|job| {
                    let record = job
                        .record
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    (!record.state.is_terminal()).then(|| (record.spawned_at, record.id.clone()))
                })
                .min()
                .map(|(_, id)| id)
                .unwrap_or_else(|| "none".to_string());
            drop(jobs);
            let mut child = child;
            kill_child_process(&mut child);
            return Err(Error::Tool(format!(
                "Background job cap reached: this session already has {live} live jobs \
                 (cap {cap}). Kill one with process_control {{action: \"kill\", job_id: \
                 \"…\"}} and relaunch — the oldest live job is {oldest_live}."
            )));
        }
        record.process_group_id = unix_group_id(&child);
        record.kill_at = chrono::Utc::now()
            + chrono::Duration::milliseconds(
                i64::try_from((kill_instant - std::time::Instant::now()).as_millis()).unwrap_or(0),
            );
        let id = record.id.clone();
        let shared = Arc::new(JobShared {
            record: Mutex::new(record),
            kill_requested: AtomicBool::new(false),
            delivered: AtomicBool::new(false),
        });
        jobs.insert(id, Arc::clone(&shared));
        drop(jobs);
        spawn_watcher(shared, self.inner.clone(), child, scratch, kill_instant);
        Ok(())
    }

    pub(crate) fn unknown_job_error(&self, job_id: &str) -> Error {
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut live: Vec<_> = jobs
            .iter()
            .filter(|(_, job)| {
                !job.record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .state
                    .is_terminal()
            })
            .map(|(id, _)| id.as_str())
            .collect();
        live.sort_unstable();
        let hint = if live.is_empty() {
            "No live jobs in this session; launch one with process_exec {background: true}.".into()
        } else {
            format!(
                "Retry with a live job id from this session: {}.",
                live.join(", ")
            )
        };
        Error::Tool(format!("Unknown job id `{job_id}` — {hint}"))
    }

    /// Instant, read-only status; `None` for an unknown job id.
    pub fn status(&self, job_id: &str) -> Option<ProcessJobStatus> {
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.get(job_id).map(|job| job.status())
    }

    /// Block up to `timeout` for a terminal state, then return the same
    /// payload as [`status`](Self::status) either way. Marks the notice
    /// delivered — the model polled deliberately and must not see the
    /// duplicate at the next boundary.
    pub async fn wait(&self, job_id: &str, timeout: Duration) -> Option<ProcessJobStatus> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let status = self.status(job_id)?;
            if status.state.is_terminal() {
                self.mark_delivered(job_id);
                return Some(status);
            }
            if tokio::time::Instant::now() >= deadline {
                return Some(status);
            }
            tokio::time::sleep(WATCH_POLL).await;
        }
    }

    /// Terminate the job's process group and mark it `killed`. Always
    /// permitted for jobs owned by this session with no approval float:
    /// killing our own child is risk-reducing, and the foreground analog
    /// (operator Stop) is also ungated.
    pub async fn kill(&self, job_id: &str) -> Result<ProcessJobStatus> {
        let shared = {
            let jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            jobs.get(job_id).cloned()
        };
        let Some(shared) = shared else {
            return Err(self.unknown_job_error(job_id));
        };
        shared.kill_requested.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + KILL_SETTLE;
        loop {
            let status = shared.status();
            if status.state.is_terminal() {
                shared.delivered.store(true, Ordering::SeqCst);
                return Ok(status);
            }
            if tokio::time::Instant::now() >= deadline {
                shared.delivered.store(true, Ordering::SeqCst);
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn mark_delivered(&self, job_id: &str) {
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(job) = jobs.get(job_id) {
            job.delivered.store(true, Ordering::SeqCst);
        }
    }

    /// Take the pending terminal-state notices, discarding any whose job a
    /// control call already delivered inline.
    pub fn drain_notices(&self) -> Vec<JobNotice> {
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut notices = self
            .inner
            .notices
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut drained = Vec::new();
        while let Some(notice) = notices.pop_front() {
            let delivered = jobs
                .get(&notice.job_id)
                .is_some_and(|job| job.delivered.load(Ordering::SeqCst));
            if !delivered {
                drained.push(notice);
            }
        }
        drained
    }

    /// Group-kill every still-running job after a bounded grace, marking each
    /// `killed` and enqueueing a reaped-flavored notice. Returns the kill
    /// count. Idempotent — every call site (drop, worker reset, shutdown
    /// drain) can call it; only `Running` jobs transition.
    pub fn terminate_all(&self, grace: Duration) -> usize {
        if !grace.is_zero() {
            std::thread::sleep(grace);
        }
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut killed = 0;
        for job in jobs.values() {
            let notice = {
                let mut record = job
                    .record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if record.state.is_terminal() {
                    continue;
                }
                record.state = ProcessJobState::Killed;
                record.finished_at = Some(chrono::Utc::now());
                JobNotice {
                    job_id: record.id.clone(),
                    run_id: record.run_id.clone(),
                    status: ProcessJobStatus::from_record(record.clone()),
                    reaped: true,
                }
            };
            job.kill_requested.store(true, Ordering::SeqCst);
            self.inner
                .notices
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push_back(notice);
            killed += 1;
        }
        killed
    }

    /// The live background jobs, by count — a probe for the job registry's
    /// own tests (a denied launch spawns nothing; an over-cap child is
    /// rejected). The product reads job state through `status`/`kill`.
    #[cfg(test)]
    pub(crate) fn live_job_count(&self) -> usize {
        let jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.values()
            .filter(|job| {
                !job.record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .state
                    .is_terminal()
            })
            .count()
    }
}

impl Drop for ProcessJobRegistry {
    fn drop(&mut self) {
        // Kill-on-drop: the session worker is going away, so nothing may
        // outlive it unaccounted. Zero grace — a drop is not a cooperative
        // drain; the shutdown drain calls `terminate_all(1s)` itself.
        self.terminate_all(Duration::ZERO);
    }
}

/// The per-job watcher: polls for exit, enforces the kill-at deadline, and
/// records every terminal state into the shared record plus the notice
/// queue. Owns the child and its scratch dir (the child's TMPDIR) for the
/// job's whole life. One thread per job, bounded by the live-job cap.
fn spawn_watcher(
    shared: Arc<JobShared>,
    inner: Arc<RegistryInner>,
    mut child: Child,
    scratch: tempfile::TempDir,
    kill_instant: std::time::Instant,
) {
    std::thread::spawn(move || {
        // The scratch dir is the child's TMPDIR — the closure owns it for the
        // job's whole life, so deletion waits for the watcher to exit.
        let _scratch_alive_until_exit = scratch;
        let outcome = loop {
            if shared.kill_requested.load(Ordering::SeqCst) {
                kill_child_process(&mut child);
                break ProcessJobState::Killed;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    break ProcessJobState::Exited {
                        code: status.code(),
                    }
                }
                Ok(None) => {
                    if std::time::Instant::now() >= kill_instant {
                        kill_child_process(&mut child);
                        break ProcessJobState::Timeout;
                    }
                }
                Err(error) => {
                    break ProcessJobState::Failed {
                        spawn_error: error.to_string(),
                    }
                }
            }
            std::thread::sleep(WATCH_POLL);
        };
        // Reap after a kill so no zombie survives the watcher.
        if matches!(outcome, ProcessJobState::Killed | ProcessJobState::Timeout) {
            let _ = child.wait();
        }
        if shared.finish(outcome) {
            let record = shared
                .record
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            inner
                .notices
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push_back(JobNotice {
                    job_id: record.id.clone(),
                    run_id: record.run_id.clone(),
                    status: ProcessJobStatus::from_record(record),
                    reaped: false,
                });
        }
    });
}

/// Group kill (the child leads its own process group), falling back to the
/// direct-child kill. Best-effort both ways — a raced exit is fine.
fn kill_child_process(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
}

#[cfg(unix)]
fn unix_group_id(child: &Child) -> Option<i32> {
    let pid = child.id() as i32;
    (pid > 0).then_some(pid)
}

#[cfg(not(unix))]
fn unix_group_id(_child: &Child) -> Option<i32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_sleeper(secs: u64) -> Child {
        let mut command = std::process::Command::new("/bin/sleep");
        command.arg(secs.to_string());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command.spawn().expect("spawn sleep fixture")
    }

    fn record(id: &str, kill_in: Duration) -> (ProcessJobRecord, std::time::Instant) {
        let kill_instant = std::time::Instant::now() + kill_in;
        let record = ProcessJobRecord {
            id: id.to_string(),
            session_id: "session".to_string(),
            run_id: Some("run".to_string()),
            command: "sleep".to_string(),
            argv_summary: format!("sleep {secs}", secs = kill_in.as_secs()),
            process_group_id: None,
            spool_path: format!(".oxagent/spool/session/{id}.txt"),
            spawned_at: chrono::Utc::now(),
            kill_at: chrono::Utc::now()
                + chrono::Duration::seconds(kill_in.as_secs().max(1) as i64),
            state: ProcessJobState::Running,
            finished_at: None,
        };
        (record, kill_instant)
    }

    fn register_sleeper(registry: &ProcessJobRegistry, id: &str, kill_in: Duration) {
        let child = spawn_sleeper(30);
        let scratch = tempfile::TempDir::new().unwrap();
        let (rec, kill_instant) = record(id, kill_in);
        registry
            .register(rec, 16, child, scratch, kill_instant)
            .unwrap();
    }

    #[tokio::test]
    async fn kill_at_deadline_fires_and_records_timeout() {
        let registry = ProcessJobRegistry::new();
        register_sleeper(&registry, "bj_deadline", Duration::from_millis(300));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let status = registry.status("bj_deadline").unwrap();
            if status.state.is_terminal() {
                assert_eq!(status.state, ProcessJobState::Timeout);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "kill-at deadline never fired"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn kill_terminates_the_whole_process_group() {
        // The group leader backgrounds its own `sleep 30` child, then waits:
        // a plain child kill would strand the grandchild; the group kill must
        // not. The marker makes the grandchild a precondition of the assertion —
        // killing the leader before it forks would leave an empty group and let
        // this pass for the wrong reason.
        let marker_dir = tempfile::TempDir::new().unwrap();
        let marker = marker_dir.path().join("grandchild-spawned");
        let mut command = std::process::Command::new("/bin/sh");
        command.args([
            "-c",
            &format!("sleep 30 & : > '{}'; wait", marker.display()),
        ]);
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        let child = command.spawn().unwrap();
        let group_id = child.id() as i32;

        let registry = ProcessJobRegistry::new();
        let scratch = tempfile::TempDir::new().unwrap();
        let (rec, kill_instant) = record("bj_group", Duration::from_secs(60));
        registry
            .register(rec, 16, child, scratch, kill_instant)
            .unwrap();

        let spawned = std::time::Instant::now() + Duration::from_secs(5);
        while !marker.exists() {
            assert!(
                std::time::Instant::now() < spawned,
                "the shell never spawned its grandchild"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let status = registry.kill("bj_group").await.unwrap();
        assert_eq!(status.state, ProcessJobState::Killed);

        // The group kill must take the grandchild with it. Poll for the group to
        // disappear: how long a SIGKILL takes to land is the scheduler's
        // business, and the assertion is about the group, not the delay.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if unsafe { libc::kill(-group_id, 0) } == -1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "process group {group_id} must be gone after kill"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn cap_rejection_names_the_cap_and_the_oldest_live_job() {
        let registry = ProcessJobRegistry::new();
        register_sleeper(&registry, "bj_first", Duration::from_secs(60));
        let child = spawn_sleeper(30);
        let scratch = tempfile::TempDir::new().unwrap();
        let (rec, kill_instant) = record("bj_second", Duration::from_secs(60));
        let error = registry
            .register(rec, 1, child, scratch, kill_instant)
            .unwrap_err()
            .to_string();
        assert!(error.contains("cap 1"), "{error}");
        assert!(error.contains("bj_first"), "{error}");
        // The rejected registration never enters the registry, so the count is
        // exact with no settling: what `register` owes on this path is the
        // child's kill, which the group-kill tests assert directly.
        assert_eq!(registry.live_job_count(), 1);
        registry.kill("bj_first").await.unwrap();
    }

    #[test]
    fn drop_kills_running_jobs() {
        let registry = ProcessJobRegistry::new();
        {
            let child = spawn_sleeper(30);
            let scratch = tempfile::TempDir::new().unwrap();
            let (rec, kill_instant) = record("bj_drop", Duration::from_secs(60));
            registry
                .register(rec, 16, child, scratch, kill_instant)
                .unwrap();
        }
        #[cfg(unix)]
        {
            let group_id = {
                let jobs = registry
                    .inner
                    .jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let job = Arc::clone(jobs.get("bj_drop").unwrap());
                drop(jobs);
                let record = job
                    .record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                record.process_group_id.unwrap()
            };
            drop(registry);
            // Poll for the group to disappear rather than guessing how long the
            // drop-time kill takes to land; the claim is that the group dies,
            // not that it dies within a fixed delay.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if unsafe { libc::kill(-group_id, 0) } == -1 {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "drop must group-kill the running job"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        #[cfg(not(unix))]
        {
            drop(registry);
        }
    }

    #[tokio::test]
    async fn wait_returns_exit_code_and_marks_notice_delivered() {
        let registry = ProcessJobRegistry::new();
        let mut command = std::process::Command::new("/bin/sleep");
        command.arg("0");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn().unwrap();
        let scratch = tempfile::TempDir::new().unwrap();
        let (rec, kill_instant) = record("bj_exit", Duration::from_secs(30));
        registry
            .register(rec, 16, child, scratch, kill_instant)
            .unwrap();

        let status = registry
            .wait("bj_exit", Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(status.state, ProcessJobState::Exited { code: Some(0) });
        // The watcher's notice raced the wait; the drain must suppress it.
        assert!(registry.drain_notices().is_empty());
    }
}
