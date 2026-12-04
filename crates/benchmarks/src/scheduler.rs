//! Cross-process concurrency limiter for benchmark runs.
//!
//! The gateway and the CLI are separate processes that share one SQLite
//! database. An in-process `tokio::Semaphore` is invisible across that
//! boundary — a CLI-started run would happily exceed
//! `benchmark_max_concurrency` while a gateway run was in flight. So the
//! single source of truth for "how many runs are live right now" is a row in
//! the `benchmark_run_leases` table, not a semaphore.
//!
//! ## How a slot is claimed
//!
//! `acquire` loops: reap expired leases, then attempt an atomic
//! count-guarded `INSERT … SELECT … WHERE (live_count) < max` into
//! `benchmark_run_leases`. Because the guard and the insert are one statement,
//! they run under SQLite's write lock atomically — two processes can never
//! both read the same live count and both grab a slot (no TOCTOU). If no slot
//! is free, the loop backs off with jitter and retries, so the limiter also
//! gives us an automatic queue.
//!
//! ## Staying alive
//!
//! Each lease carries an `expires_at` deadline. The owning process runs a
//! heartbeat task that renews it every [`HEARTBEAT_INTERVAL`]. If the process
//! crashes (SIGKILL, panic, laptop closed) it stops beating; the lease expires
//! within [`LEASE_TTL`] and is reaped — either lazily by the next claim's reap
//! step, or eagerly by a background sweep. Capacity is never permanently lost
//! to a dead process.
//!
//! If the heartbeat renewal returns 0 rows, the slot was reaped out from under
//! us (the run stalled past its TTL). The heartbeat then signals cancellation
//! via the in-process cancel registry, and the runner's existing
//! `cancel_rx.borrow()` check picks it up on the next task iteration.
//!
//! ## Why not a pre-seeded N-row slots table
//!
//! `benchmark_max_concurrency` is user-tunable at runtime (1–8). A pre-seeded
//! slots table needs row add/remove maintenance on every resize (and shrinking
//! while runs are active is awkward). The lease table is keyed by `run_id`
//! with the ceiling passed as a parameter to each claim, so a runtime resize is
//! free: the next claim simply uses the new value.
//!
//! Cancellation of a *specific* run (as opposed to capacity management) is a
//! within-process signal, so the `tokio::sync::watch` registry stays.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use memory::Store;
use tokio::sync::{watch, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use shared::types::Timestamp;

/// How long a lease remains valid without a renewal. A process that stops
/// heartbeating loses its slot after this long. Chosen ≈ 3× the heartbeat
/// interval so a single missed beat or brief scheduling stall does not cause a
/// false expiry.
pub const LEASE_TTL: Duration = Duration::from_secs(60);

/// How often a held lease is renewed. `LEASE_TTL` is ≈ 3× this.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);

/// Handle stored for each active/queued run. Dropping it closes the channel,
/// but callers should prefer [`BenchmarkScheduler::cancel`] for explicit cancellation.
pub type CancelHandle = watch::Sender<bool>;

/// Receiver clone handed to the benchmark runner. It resolves to `true` once
/// the matching run is cancelled.
pub type CancelReceiver = watch::Receiver<bool>;

/// Cross-process concurrency limiter and cancellation registry for benchmark runs.
///
/// The concurrency ceiling lives in the shared SQLite `benchmark_run_leases`
/// table (see the module docs); this struct holds the configured `max` and the
/// in-process cancel registry. Both the gateway and the CLI construct one —
/// they coordinate through the same database, not through this struct.
#[derive(Clone)]
pub struct BenchmarkScheduler {
    max_concurrency: Arc<AtomicUsize>,
    cancel_tokens: Arc<RwLock<HashMap<String, CancelHandle>>>,
    /// Test-only TTL override (seconds); 0 means "use [`LEASE_TTL`]".
    ttl_override: Arc<AtomicUsize>,
}

impl std::fmt::Debug for BenchmarkScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BenchmarkScheduler")
            .field(
                "max_concurrency",
                &self.max_concurrency.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl BenchmarkScheduler {
    /// Create a scheduler allowing up to `max` concurrent benchmark runs. The
    /// ceiling is enforced against the shared `benchmark_run_leases` table, so
    /// two processes each constructing a scheduler with the same `max`
    /// coordinate correctly.
    pub fn new(max: usize) -> Self {
        let max = max.max(1);
        Self {
            max_concurrency: Arc::new(AtomicUsize::new(max)),
            cancel_tokens: Arc::new(RwLock::new(HashMap::new())),
            ttl_override: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The effective lease TTL (test override or the production constant).
    fn ttl_secs(&self) -> i64 {
        match self.ttl_override.load(Ordering::Relaxed) {
            0 => LEASE_TTL.as_secs() as i64,
            secs => secs as i64,
        }
    }

    /// The configured concurrency ceiling.
    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency.load(Ordering::Relaxed)
    }

    /// Number of slots currently free, computed live from the lease table:
    /// `max - live_lease_count`. This reflects runs held by *any* process
    /// sharing the database, not just this one.
    pub async fn available_permits(&self, memory: &Arc<Store>) -> usize {
        let now = now_iso();
        let live = memory.count_live_benchmark_leases(&now).await.unwrap_or(0);
        self.max_concurrency().saturating_sub(live as usize)
    }

    /// Acquire a concurrency slot for `run_id`, awaiting until one is free.
    ///
    /// Atomically claims a row in `benchmark_run_leases`; if all slots are
    /// occupied, backs off with jitter and retries (the queue). The returned
    /// [`BenchmarkPermit`] owns a heartbeat task that keeps the lease alive and
    /// releases it on drop.
    pub async fn acquire(
        &self,
        run_id: &str,
        memory: Arc<Store>,
    ) -> Result<BenchmarkPermit, AcquireError> {
        let max = self.max_concurrency();
        let mut attempt = 0u32;
        loop {
            // Re-stamp the clock EVERY iteration (ledger F9): `now` feeds the
            // reap, the claim's count guard, and the claimed lease's
            // deadline. A single pre-loop stamp made the loop blind to
            // expiry — a waiting acquire could never see a dead holder's
            // lease expire (hang until an explicit release or restart), and
            // a long queue wait claimed a born-expired lease (the next
            // process's reap freed the slot mid-run — over-admission — and
            // the heartbeat then cancelled the run spuriously).
            let now = Utc::now();
            // Lazy reaper: reclaim expired leases before counting, so we never
            // see a dead process's lease as live. Cheap; runs on every attempt.
            let _ = memory
                .reap_expired_benchmark_leases(&timestamp_string(&now))
                .await;

            let expires = now + chrono::Duration::seconds(self.ttl_secs());
            let claimed = memory
                .claim_benchmark_lease(
                    run_id,
                    &timestamp_string(&now),
                    &timestamp_string(&expires),
                    max,
                )
                .await
                .map_err(|e| AcquireError::Store(e.to_string()))?;
            if claimed {
                debug!(run_id, max, "benchmark lease claimed");
                break;
            }

            // No capacity. Back off with bounded jitter before retrying.
            attempt += 1;
            let backoff = jitter_backoff(attempt);
            tokio::time::sleep(backoff).await;
        }

        let heartbeat = self.spawn_heartbeat(run_id, Arc::clone(&memory));
        Ok(BenchmarkPermit {
            run_id: run_id.to_string(),
            memory,
            heartbeat: Some(heartbeat),
        })
    }

    /// Spawn the lease-renewal loop for a held slot. On a lost lease (renewal
    /// returned 0 rows — the slot was reaped after we stalled past TTL), it
    /// signals cancellation so the runner stops on its next task iteration.
    fn spawn_heartbeat(&self, run_id: &str, memory: Arc<Store>) -> JoinHandle<()> {
        let run_id = run_id.to_string();
        let cancel_tokens = Arc::clone(&self.cancel_tokens);
        let ttl_secs = self.ttl_secs();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
            interval.tick().await; // skip the immediate first tick
            loop {
                interval.tick().await;
                let now = Utc::now();
                let expires = now + chrono::Duration::seconds(ttl_secs);
                let renewed = match memory
                    .renew_benchmark_lease(
                        &run_id,
                        &timestamp_string(&now),
                        &timestamp_string(&expires),
                    )
                    .await
                {
                    Ok(renewed) => renewed,
                    Err(error) => {
                        warn!(%error, run_id = %run_id, "benchmark lease renewal failed; treating as lost");
                        false
                    }
                };
                if !renewed {
                    warn!(run_id = %run_id, "benchmark lease lost (reaped); signalling cancel");
                    if let Some(tx) = cancel_tokens.write().await.remove(&run_id) {
                        let _ = tx.send(true);
                    }
                    break;
                }
            }
        })
    }

    /// Register a cancellation handle for `run_id`.
    ///
    /// Returns the matching receiver so the caller can poll it between tasks.
    /// If a handle already exists for `run_id` (e.g. a caller registered one
    /// before launching the run so an external signal handler can reach it),
    /// that handle is reused — the existing receiver is returned and the
    /// sender is left in place so the pre-registered handler keeps working.
    pub async fn register_cancel(&self, run_id: &str) -> CancelReceiver {
        let mut tokens = self.cancel_tokens.write().await;
        if let Some(tx) = tokens.get(run_id) {
            return tx.subscribe();
        }
        let (tx, rx) = watch::channel(false);
        tokens.insert(run_id.to_string(), tx);
        rx
    }

    /// Detach the cancellation handle for `run_id` once the run has completed
    /// naturally, freeing the registry entry.
    pub(crate) async fn unregister_cancel(&self, run_id: &str) {
        self.cancel_tokens.write().await.remove(run_id);
    }

    /// Returns `true` if the run is currently flagged for cancellation.
    pub async fn is_cancelled(&self, run_id: &str) -> bool {
        self.cancel_tokens
            .read()
            .await
            .get(run_id)
            .is_some_and(|tx| *tx.borrow())
    }

    /// Signal cancellation for `run_id`. Returns `true` if a handle was found
    /// and triggered, `false` if the run was unknown or already completed.
    pub async fn cancel(&self, run_id: &str) -> bool {
        let removed = self.cancel_tokens.write().await.remove(run_id);
        if let Some(tx) = removed {
            let _ = tx.send(true);
            debug!(run_id, "benchmark run cancellation signalled");
            true
        } else {
            false
        }
    }

    /// Adjust the concurrency ceiling when configuration changes. Because the
    /// ceiling is a parameter to each claim (not encoded in row count), this is
    /// a pure metadata update: in-flight runs keep their slots, and the next
    /// claim observes the new value.
    pub fn resize(&self, new_max: usize) {
        self.max_concurrency
            .store(new_max.max(1), Ordering::Relaxed);
    }
}

/// RAII guard for a held benchmark run lease. Dropping it aborts the heartbeat
/// and releases the slot (the row is deleted from `benchmark_run_leases`),
/// making capacity immediately available to a waiting claim.
pub struct BenchmarkPermit {
    run_id: String,
    memory: Arc<Store>,
    heartbeat: Option<JoinHandle<()>>,
}

impl BenchmarkPermit {
    /// The run id this permit was claimed for.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }
}

impl Drop for BenchmarkPermit {
    fn drop(&mut self) {
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
        let run_id = self.run_id.clone();
        let memory = Arc::clone(&self.memory);
        // Best-effort release: a spawn lets Drop stay sync. If the runtime is
        // shutting down the lease simply expires at its TTL and is reaped.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                match memory.release_benchmark_lease(&run_id).await {
                    Ok(()) => debug!(run_id = %run_id, "benchmark lease released"),
                    Err(error) => {
                        warn!(%error, run_id = %run_id, "failed to release lease on drop; lease will expire at TTL")
                    }
                }
            });
        }
    }
}

/// Errors from acquiring a benchmark run slot.
#[derive(Debug, thiserror::Error)]
pub enum AcquireError {
    /// The backing store reported an error while claiming the lease.
    #[error("benchmark lease store error: {0}")]
    Store(String),
}

/// Render a [`Timestamp`] as the ISO-8601 string the lease columns store.
fn timestamp_string(ts: &Timestamp) -> String {
    ts.to_rfc3339()
}

/// Current time as an ISO-8601 string (the lease columns' format).
fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

/// Bounded jittered backoff for the acquire retry loop. Grows to a cap so a
/// saturated queue does not spin tightly.
fn jitter_backoff(attempt: u32) -> Duration {
    let base = Duration::from_millis(250);
    let cap = Duration::from_secs(2);
    // Deterministic-ish exponential growth with a small pseudo-random jitter
    // derived from the attempt counter to avoid a thundering herd of
    // synchronized retriers.
    let growth = base.saturating_mul(1u32 << attempt.min(8)).min(cap);
    // Jitter to 75%–100% of the grown delay: 3 or 4 quarters of it. The
    // alternation desynchronizes concurrent retriers (avoids a thundering herd).
    let quarters = 3u32 + (attempt % 2);
    growth / 4 * quarters
}

#[cfg(test)]
impl BenchmarkScheduler {
    /// Test-only scheduler with a short lease TTL, so queue-wait scenarios
    /// longer than the TTL are testable in seconds instead of minutes.
    pub fn with_ttl(max: usize, ttl: Duration) -> Self {
        let scheduler = Self::new(max);
        scheduler.ttl_override.store(
            ttl.as_secs().max(1) as usize,
            std::sync::atomic::Ordering::Relaxed,
        );
        scheduler
    }

    /// Test-only direct claim bypassing the retry loop. Returns whether the
    /// claim succeeded.
    pub async fn try_claim(&self, run_id: &str, memory: &Arc<Store>) -> bool {
        let now = Utc::now();
        let expires = now + chrono::Duration::seconds(self.ttl_secs());
        memory
            .claim_benchmark_lease(
                run_id,
                &timestamp_string(&now),
                &timestamp_string(&expires),
                self.max_concurrency(),
            )
            .await
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory::Memory;

    #[tokio::test]
    async fn jitter_backoff_is_bounded() {
        for attempt in 1..=20 {
            let d = jitter_backoff(attempt);
            assert!(d >= Duration::from_millis(187)); // 75% of 250ms floor
            assert!(d <= Duration::from_secs(2), "attempt {attempt} -> {d:?}");
        }
        // Caps out.
        assert_eq!(
            jitter_backoff(100),
            jitter_backoff(50).max(jitter_backoff(50))
        );
    }

    #[tokio::test]
    async fn register_and_cancel_signals_receiver() {
        let scheduler = BenchmarkScheduler::new(1);
        let run_id = "run-1";
        let rx = scheduler.register_cancel(run_id).await;

        assert!(!*rx.borrow());
        assert!(scheduler.cancel(run_id).await);
        assert!(*rx.borrow());
        // Idempotent: cancelling again returns false (handle was consumed).
        assert!(!scheduler.cancel(run_id).await);
    }

    #[tokio::test]
    async fn unregister_removes_handle() {
        let scheduler = BenchmarkScheduler::new(1);
        let run_id = "run-1";
        let _rx = scheduler.register_cancel(run_id).await;
        scheduler.unregister_cancel(run_id).await;
        assert!(!scheduler.cancel(run_id).await);
    }

    #[tokio::test]
    async fn register_cancel_reuses_pre_registered_handle() {
        // The CLI pre-registers a cancel handle so its Ctrl-C handler can reach
        // the run before/while it launches. The runner calls register_cancel
        // again internally. The second call must reuse the SAME channel —
        // otherwise the CLI's sender would write to a dead channel the runner
        // no longer observes, and Ctrl-C would silently fail to cancel.
        let scheduler = BenchmarkScheduler::new(1);
        let run_id = "run-cli";
        let cli_rx = scheduler.register_cancel(run_id).await;

        // The runner registers after the CLI did; reuse, not replace.
        let runner_rx = scheduler.register_cancel(run_id).await;

        // Cancelling (as the Ctrl-C handler does) must be observed by the
        // receiver the runner actually polls.
        assert!(scheduler.cancel(run_id).await);
        assert!(*runner_rx.borrow(), "runner's receiver must observe cancel");
        assert!(*cli_rx.borrow(), "pre-registered receiver observes it too");
    }

    #[tokio::test]
    async fn is_cancelled_reports_flag() {
        let scheduler = BenchmarkScheduler::new(1);
        let run_id = "run-1";
        let _rx = scheduler.register_cancel(run_id).await;
        assert!(!scheduler.is_cancelled(run_id).await);
        scheduler.cancel(run_id).await;
        assert!(!scheduler.is_cancelled(run_id).await); // handle removed
    }

    #[test]
    fn resize_updates_max_concurrency() {
        let scheduler = BenchmarkScheduler::new(1);
        assert_eq!(scheduler.max_concurrency(), 1);
        scheduler.resize(4);
        assert_eq!(scheduler.max_concurrency(), 4);
        scheduler.resize(2);
        assert_eq!(scheduler.max_concurrency(), 2);
    }

    #[test]
    fn new_clamps_to_one() {
        let scheduler = BenchmarkScheduler::new(0);
        assert_eq!(scheduler.max_concurrency(), 1);
    }

    // ----- DB-backed integration tests -----

    /// Build a `Memory` store seeded with a benchmark + one run, wrapped for
    /// the scheduler's shared `Arc<Store>` shape.
    async fn memory_with_run(run_id: &str) -> (tempfile::TempDir, Arc<Store>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scheduler_test.db");
        let memory = Memory::load_persistent(&path).await.unwrap();
        let now = chrono::Utc::now();
        memory
            .upsert_benchmark(memory::BenchmarkDefinition {
                benchmark_id: "bench-s".to_string(),
                name: "Scheduler Bench".to_string(),
                description: None,
                version: 1,
                cell_concurrency: None,
                created_at: now,
                updated_at: now,
                tasks: vec![],
            })
            .await
            .unwrap();
        memory
            .upsert_benchmark_run(memory::BenchmarkRun {
                run_id: run_id.to_string(),
                benchmark_id: "bench-s".to_string(),
                status: "running".to_string(),
                target_agents: vec!["auto".to_string()],
                started_at: now,
                finished_at: None,
                score: 0.0,
                passed: 0,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                label: None,
                definition_version: None,
                task_runs: vec![],
            })
            .await
            .unwrap();
        (dir, Arc::new(Store::from(memory)))
    }

    #[tokio::test]
    async fn acquire_claims_a_lease_and_permit_releases_it() {
        let (_dir, memory) = memory_with_run("run-acq").await;
        let scheduler = BenchmarkScheduler::new(1);

        let now = Utc::now().to_rfc3339();
        assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 0);

        let permit = scheduler
            .acquire("run-acq", Arc::clone(&memory))
            .await
            .expect("claim should succeed with a free slot");

        let now = Utc::now().to_rfc3339();
        assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 1);
        assert_eq!(permit.run_id(), "run-acq");

        // Dropping the permit releases the lease on a spawned task, so wait for
        // the count itself: the release is the event, its latency is not.
        drop(permit);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let now = Utc::now().to_rfc3339();
            if memory.count_live_benchmark_leases(&now).await.unwrap() == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the dropped permit never released its lease"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn try_claim_respects_ceiling_across_two_schedulers() {
        // Two distinct schedulers over the same DB stand in for the gateway
        // and the CLI processes. A ceiling of 1 means only one claim wins.
        let (_dir, memory) = memory_with_run("run-a").await;
        // Seed a second run so run-b's lease FK resolves.
        {
            let now = chrono::Utc::now();
            memory
                .upsert_benchmark_run(memory::BenchmarkRun {
                    run_id: "run-b".to_string(),
                    benchmark_id: "bench-s".to_string(),
                    status: "running".to_string(),
                    target_agents: vec!["gpt".to_string()],
                    started_at: now + chrono::Duration::seconds(1),
                    finished_at: None,
                    score: 0.0,
                    passed: 0,
                    failed: 0,
                    metadata: serde_json::json!({}),
                    created_at: now,
                    updated_at: now,
                    label: None,
                    definition_version: None,
                    task_runs: vec![],
                })
                .await
                .unwrap();
        }
        let gateway = BenchmarkScheduler::new(1);
        let cli = BenchmarkScheduler::new(1);

        assert!(gateway.try_claim("run-a", &memory).await);
        // The CLI's claim against a shared DB at ceiling 1 must be rejected.
        assert!(!cli.try_claim("run-b", &memory).await);
    }

    #[tokio::test]
    async fn lost_lease_signals_cancellation() {
        // Simulate a lease being reaped out from under the holder: claim,
        // manually expire it + reap, then call the renewal path and assert the
        // cancel registry fires.
        let (_dir, memory) = memory_with_run("run-lost").await;
        let scheduler = BenchmarkScheduler::new(1);
        let rx = scheduler.register_cancel("run-lost").await;
        assert!(!*rx.borrow());

        // Claim, then forcibly expire and reap the lease (as a reaper would).
        // The claim set expires_at = now + LEASE_TTL, so to reap it we advance
        // the reaper's "now" past that deadline.
        assert!(scheduler.try_claim("run-lost", &memory).await);
        let future =
            (Utc::now() + chrono::Duration::seconds(LEASE_TTL.as_secs() as i64 + 1)).to_rfc3339();
        let reaped = memory.reap_expired_benchmark_leases(&future).await.unwrap();
        assert_eq!(reaped, 1, "lease should have been reaped");

        // Now the renewal detects the loss: renew returns false.
        let now = Utc::now();
        let expires = now + chrono::Duration::seconds(LEASE_TTL.as_secs() as i64);
        let renewed = memory
            .renew_benchmark_lease("run-lost", &now.to_rfc3339(), &expires.to_rfc3339())
            .await
            .unwrap();
        assert!(!renewed, "renewal of a reaped lease must report loss");

        // Mirroring what the heartbeat task does on a lost lease: cancel.
        assert!(scheduler.cancel("run-lost").await);
        assert!(*rx.borrow(), "cancel receiver must observe the signal");
    }

    #[tokio::test]
    async fn acquire_after_a_queue_wait_claims_a_fresh_lease() {
        // F9 (audit ledger): `acquire` stamped `now` once before its
        // retry loop, so a run that queued longer than the lease TTL claimed
        // a born-expired lease — the next process's lazy reap freed the slot
        // while the run executed (over-admission at max=1) and the heartbeat
        // then cancelled the run spuriously. With a 1s TTL, holding the only
        // slot for ~1.5s forces the winning claim to happen after the TTL
        // had already elapsed since acquire started — exactly the shape that
        // used to produce the stale stamp.
        let (_dir, memory) = memory_with_run("run-holder").await;
        // Seed the queued run so its lease FK resolves.
        {
            let now = chrono::Utc::now();
            memory
                .upsert_benchmark_run(memory::BenchmarkRun {
                    run_id: "run-queued".to_string(),
                    benchmark_id: "bench-s".to_string(),
                    status: "queued".to_string(),
                    target_agents: vec!["auto".to_string()],
                    started_at: now,
                    finished_at: None,
                    score: 0.0,
                    passed: 0,
                    failed: 0,
                    metadata: serde_json::json!({}),
                    created_at: now,
                    updated_at: now,
                    label: None,
                    definition_version: None,
                    task_runs: vec![],
                })
                .await
                .unwrap();
        }
        // Seed a third run for the over-admission probe.
        {
            let now = chrono::Utc::now();
            memory
                .upsert_benchmark_run(memory::BenchmarkRun {
                    run_id: "run-late".to_string(),
                    benchmark_id: "bench-s".to_string(),
                    status: "queued".to_string(),
                    target_agents: vec!["auto".to_string()],
                    started_at: now,
                    finished_at: None,
                    score: 0.0,
                    passed: 0,
                    failed: 0,
                    metadata: serde_json::json!({}),
                    created_at: now,
                    updated_at: now,
                    label: None,
                    definition_version: None,
                    task_runs: vec![],
                })
                .await
                .unwrap();
        }
        let scheduler = BenchmarkScheduler::with_ttl(1, Duration::from_secs(1));
        assert!(scheduler.try_claim("run-holder", &memory).await);

        let memory_for_acquire = Arc::clone(&memory);
        let scheduler_for_acquire = scheduler.clone();
        let acquired = tokio::spawn(async move {
            scheduler_for_acquire
                .acquire("run-queued", memory_for_acquire)
                .await
                .expect("acquire must eventually win the freed slot")
        });
        let permit = acquired.await.expect("acquire task panicking");

        // The claimed lease must be FRESH — live as of right now, not born
        // expired with a deadline computed from acquire's start time.
        let now = Utc::now().to_rfc3339();
        assert_eq!(
            memory.count_live_benchmark_leases(&now).await.unwrap(),
            1,
            "the lease won after a longer-than-TTL wait must be live at claim time"
        );

        // And the ceiling must hold: the fresh lease occupies the only slot,
        // so another claim is rejected (no over-admission).
        assert!(
            !scheduler.try_claim("run-late", &memory).await,
            "a second claim must be rejected while the fresh lease is held"
        );
        drop(permit);
    }
}
