//! F-SWARM-02: wave-level AIMD flow control.
//!
//! Kimi Code's `AgentSwarm` adapts concurrency under provider rate limits:
//! a throttled agent is suspended and requeued with the same agent id (its
//! progress survives), the capacity controller shrinks (throttled), and one
//! slot is restored per quiet interval. OxAgent's shape: the wave's width is
//! the concurrency semaphore the children already acquire, so the controller
//! enforces its target by holding **reserve permits** withdrawn from that
//! same semaphore — a shrink takes permits out of circulation (children see
//! the reduced capacity through their plain acquire), a growth puts them
//! back. No new gating path exists for the width to drift from.
//!
//! The controller is deliberately per-launch for hermetic surfaces: no
//! cross-run state, no schema. Rate limits are provider-account-wide, so
//! chat subagent runs ALSO acquire [`process_flow`] — one shared
//! process-level controller — while benchmark cells and CLI runs stay
//! per-launch only.

use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use shared::error::{Error, Result};

/// Tuning knobs, copied from `[swarm]` at orchestrator construction and
/// launch-frozen like every other swarm key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FlowTuning {
    /// Minimum spacing between width shrinks — a burst of rate-limited
    /// deaths collapses the width once per window, not once per child.
    pub shrink_cooldown: Duration,
    /// Additive increase interval: after this long with no rate-limited
    /// child death, the width grows by one slot.
    pub quiet_grow: Duration,
}

/// The process-wide shared controller (the recorded follow-up to the
/// per-launch design): chat subagent launches share ONE AIMD controller, so
/// N concurrent sessions' children act as one fleet against a provider
/// account's rate limits — a 429 in any participating run shrinks everyone's
/// width, and quiet intervals grow it back fleet-wide. Sized to `[swarm]
/// max_workers` (the single-launch ceiling): high enough that the shared
/// gate never binds below the fleet's natural demand at full width, so it
/// costs nothing until a shrink lands below it. Each run keeps its own
/// per-launch width gate and acquires HERE in addition (process-first, then
/// launch — the same order at every site, so the two semaphores cannot
/// deadlock). Timing is process-frozen; a newer gateway generation can resize
/// the shared gate without resetting backoff. Benchmark cells and CLI
/// runs stay hermetic (per-launch only) — a scored surface can never couple
/// to whatever else the process is doing.
pub(crate) fn process_flow(config: &config::SwarmConfig, generation: u64) -> Arc<SwarmFlow> {
    static PROCESS_FLOW: OnceLock<Arc<SwarmFlow>> = OnceLock::new();
    let flow = PROCESS_FLOW
        .get_or_init(|| {
            SwarmFlow::new(
                config.max_workers as usize,
                FlowTuning {
                    shrink_cooldown: Duration::from_millis(config.flow_shrink_cooldown_ms),
                    quiet_grow: Duration::from_millis(config.flow_quiet_grow_ms),
                },
            )
        })
        .clone();
    flow.resize(generation, config.max_workers as usize);
    flow
}

/// Counters surfaced at wave drain for the §5 measurement (AIMD events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlowStats {
    pub width: usize,
    pub max: usize,
    pub shrinks: u64,
    pub grows: u64,
    pub requeues: u64,
}

struct FlowState {
    generation: u64,
    max: usize,
    capacity: usize,
    /// Target width, always in `[1, max]`. Enforced by holding
    /// `max - width` reserve permits; the length of `reserves` can lag the
    /// target while every permit is in flight (a shrink then lands as
    /// permits are released — see [`SwarmFlow::rebalance`]).
    width: usize,
    reserves: Vec<OwnedSemaphorePermit>,
    last_shrink: Option<Instant>,
    last_rate_limited: Option<Instant>,
    last_growth: Option<Instant>,
    shrinks: u64,
    grows: u64,
    requeues: u64,
}

/// The per-launch AIMD capacity controller. Shared by every child of every
/// wave of one launch (the same lifetime the concurrency semaphore had).
pub(crate) struct SwarmFlow {
    tuning: FlowTuning,
    semaphore: Arc<Semaphore>,
    state: Mutex<FlowState>,
}

impl SwarmFlow {
    /// Build a controller over `max` slots at full width.
    pub(crate) fn new(max: usize, tuning: FlowTuning) -> Arc<Self> {
        Arc::new(Self {
            tuning,
            semaphore: Arc::new(Semaphore::new(max.max(1))),
            state: Mutex::new(FlowState {
                generation: 0,
                max: max.max(1),
                capacity: max.max(1),
                width: max.max(1),
                reserves: Vec::new(),
                last_shrink: None,
                last_rate_limited: None,
                last_growth: None,
                shrinks: 0,
                grows: 0,
                requeues: 0,
            }),
        })
    }

    fn resize(&self, generation: u64, max: usize) {
        let mut state = self.lock();
        if generation <= state.generation {
            return;
        }
        state.generation = generation;
        let max = max.max(1);
        if max > state.capacity {
            self.semaphore.add_permits(max - state.capacity);
            state.capacity = max;
        }
        state.width = if state.width == state.max {
            max
        } else {
            state.width.min(max)
        };
        state.max = max;
        self.rebalance_locked(&mut state);
    }

    pub(crate) fn stats(&self) -> FlowStats {
        let state = self.lock();
        FlowStats {
            width: state.width,
            max: state.max,
            shrinks: state.shrinks,
            grows: state.grows,
            requeues: state.requeues,
        }
    }

    /// Multiplicative decrease. One call per rate-limited child death; the
    /// shrink itself is throttled to once per `shrink_cooldown` (a burst of
    /// deaths still stamps `last_rate_limited`, resetting the quiet clock).
    pub(crate) fn on_rate_limited(&self, now: Instant) {
        let mut state = self.lock();
        state.last_rate_limited = Some(now);
        let cooled = state
            .last_shrink
            .is_none_or(|at| now.duration_since(at) >= self.tuning.shrink_cooldown);
        if cooled && state.width > 1 {
            state.width = (state.width / 2).max(1);
            state.last_shrink = Some(now);
            state.shrinks += 1;
            tracing::info!(
                width = state.width,
                max = state.max,
                "swarm flow: rate-limited child death; width shrunk"
            );
        }
        self.rebalance_locked(&mut state);
    }

    /// A suspended child was requeued (same session) — telemetry only.
    pub(crate) fn note_requeue(&self) {
        self.lock().requeues += 1;
    }

    /// Additive increase, evaluated lazily at natural events (a child
    /// acquiring a slot) rather than on a timer: width only matters when
    /// someone wants a permit, so a quiet controller costs nothing. One slot
    /// per full `quiet_grow` interval with no rate-limited death in between,
    /// and a full interval between consecutive grows.
    pub(crate) fn advance(&self, now: Instant) {
        let mut state = self.lock();
        if state.width < state.max {
            let quiet_for = |stamp: Option<Instant>| {
                stamp.is_none_or(|at| now.duration_since(at) >= self.tuning.quiet_grow)
            };
            if quiet_for(state.last_rate_limited) && quiet_for(state.last_growth) {
                state.width += 1;
                state.last_growth = Some(now);
                state.grows += 1;
                tracing::info!(
                    width = state.width,
                    max = state.max,
                    "swarm flow: quiet interval elapsed; width grows"
                );
            }
        }
        self.rebalance_locked(&mut state);
    }

    /// Acquire one slot — the width-aware replacement for a bare semaphore
    /// acquire. Growth is evaluated first (a later wave or a requeued child
    /// is the natural moment to restore width), then the plain acquire runs
    /// against the same semaphore the reserves are withdrawn from, so the
    /// reduced capacity is enforced without a second gate.
    pub(crate) async fn acquire(self: &Arc<Self>, now: Instant) -> Result<FlowPermit> {
        self.advance(now);
        let semaphore = Arc::clone(&self.semaphore);
        let permit = semaphore
            .acquire_owned()
            .await
            .map_err(|e| Error::Agent(format!("swarm flow gate closed: {e}")))?;
        Ok(FlowPermit {
            permit: Some(permit),
            flow: Arc::downgrade(self),
        })
    }

    /// Bring the reserve count in line with the target width. Withdrawals
    /// are best-effort (`try_acquire`): when every permit is in flight the
    /// reserves lag until a release rebalances — the shrink then lands on
    /// the next slot that frees, never on a running child.
    fn rebalance(&self) {
        let mut state = self.lock();
        self.rebalance_locked(&mut state);
    }

    fn rebalance_locked(&self, state: &mut FlowState) {
        let want = state.capacity - state.width;
        // Truncating drops the surplus reserves — each drop returns its
        // permit, growing the available capacity.
        state.reserves.truncate(want);
        while state.reserves.len() < want {
            match Arc::clone(&self.semaphore).try_acquire_owned() {
                Ok(permit) => state.reserves.push(permit),
                Err(_) => break,
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FlowState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One acquired slot. Dropping it releases the permit back to the semaphore
/// **and** rebalances the reserves, so a shrink that was blocked by in-flight
/// permits lands exactly here.
pub(crate) struct FlowPermit {
    permit: Option<OwnedSemaphorePermit>,
    flow: Weak<SwarmFlow>,
}

impl Drop for FlowPermit {
    fn drop(&mut self) {
        // Release the slot BEFORE rebalancing: `Drop::drop` runs ahead of
        // field drops, so a rebalance that waited for the implicit field
        // drop would still see this permit held and the reserve a shrink
        // wanted could never land on the freeing slot.
        drop(self.permit.take());
        if let Some(flow) = self.flow.upgrade() {
            flow.rebalance();
        }
    }
}

impl std::fmt::Debug for FlowPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlowPermit").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUNING: FlowTuning = FlowTuning {
        shrink_cooldown: Duration::from_secs(30),
        quiet_grow: Duration::from_secs(180),
    };

    fn t(secs: u64) -> Instant {
        // A synthetic monotonic base plus the offset under test — the
        // controller only ever compares `Instant`s it was given.
        Instant::now() + Duration::from_secs(secs)
    }

    #[test]
    fn injected_rate_limits_shrink_width_with_cooldown() {
        // F-SWARM-02 acceptance: injected 429s shrink width. AIMD decrease is
        // multiplicative (halve, floor 1) and throttled — a second death
        // inside the cooldown window does not shrink again (the burst is one
        // signal, not N).
        let flow = SwarmFlow::new(8, TUNING);
        assert_eq!(flow.stats().width, 8);

        flow.on_rate_limited(t(0));
        assert_eq!(flow.stats().width, 4);
        assert_eq!(flow.semaphore.available_permits(), 4, "reserves withdrawn");

        flow.on_rate_limited(t(5)); // within the 30s cooldown
        assert_eq!(flow.stats().width, 4, "shrink is throttled");

        flow.on_rate_limited(t(31));
        assert_eq!(flow.stats().width, 2);

        flow.on_rate_limited(t(62));
        flow.on_rate_limited(t(63));
        assert_eq!(flow.stats().width, 1, "floor is one slot");

        let stats = flow.stats();
        assert_eq!(stats.shrinks, 3); // 8→4, 4→2, 2→1
    }

    #[test]
    fn quiet_intervals_restore_width_one_slot_at_a_time() {
        // F-SWARM-02 acceptance: a quiet interval restores width — one slot
        // per full interval measured from the LAST rate-limited death (every
        // 429 stamps the quiet clock, throttled or not), a full interval
        // between grows, capped at max.
        let flow = SwarmFlow::new(4, TUNING);
        flow.on_rate_limited(t(0)); // 4 → 2
        flow.on_rate_limited(t(31)); // 2 → 1
        assert_eq!(flow.stats().width, 1);

        flow.advance(t(210));
        assert_eq!(flow.stats().width, 1, "quiet interval not yet elapsed");

        flow.advance(t(211)); // 31 + 180: quiet since the last 429
        assert_eq!(flow.stats().width, 2, "one slot per quiet interval");
        assert_eq!(flow.semaphore.available_permits(), 2, "reserve returned");

        flow.advance(t(212));
        assert_eq!(
            flow.stats().width,
            2,
            "growth needs a full interval since the last"
        );

        flow.advance(t(391)); // 211 + 180
        assert_eq!(flow.stats().width, 3);
        flow.advance(t(571)); // 391 + 180
        assert_eq!(flow.stats().width, 4, "capped at max");
        flow.advance(t(999));
        assert_eq!(flow.stats().width, 4);

        // A rate-limited death at full width still shrinks — that is the
        // point — and one inside the cooldown resets the quiet clock
        // without shrinking again.
        flow.on_rate_limited(t(1000)); // 4 → 2
        flow.on_rate_limited(t(1001)); // throttled, but stamps the quiet clock
        flow.advance(t(1180));
        assert_eq!(flow.stats().width, 2, "quiet clock reset by the recent 429");
        flow.advance(t(1181)); // 1001 + 180
        assert_eq!(
            flow.stats().width,
            3,
            "a full quiet interval since the last 429 grows"
        );
    }

    #[tokio::test]
    async fn a_released_slot_rebalances_pending_reserves() {
        // A shrink arriving while every permit is in flight cannot withdraw
        // reserves immediately; the release of any slot tops them up, so the
        // width lands on the next acquisition rather than never.
        let flow = SwarmFlow::new(2, TUNING);
        let a = flow.acquire(t(0)).await.unwrap();
        let _b = flow.acquire(t(0)).await.unwrap();
        assert_eq!(flow.semaphore.available_permits(), 0);

        flow.on_rate_limited(t(1)); // target 1, but both slots busy
        assert_eq!(flow.stats().width, 1);
        assert_eq!(flow.semaphore.available_permits(), 0, "shrink deferred");

        drop(_b); // a child finishes — its slot frees and is withdrawn as the reserve
        assert_eq!(
            flow.semaphore.available_permits(),
            0,
            "the freed slot became the reserve; effective width is 1"
        );
        drop(a); // the last holder leaves; one reserve stays, one slot serves
        assert_eq!(flow.semaphore.available_permits(), 1);
    }

    #[tokio::test]
    async fn acquire_advances_growth_for_later_waves() {
        // The lazy-growth contract: a later wave's first acquire is the
        // moment restored width becomes observable — no timer runs.
        let flow = SwarmFlow::new(3, TUNING);
        flow.on_rate_limited(t(0)); // 3 → 1
        assert_eq!(flow.stats().width, 1);

        let _held = flow.acquire(t(200)).await.unwrap();
        assert_eq!(flow.stats().width, 2, "the acquire itself grew the width");
        assert_eq!(flow.semaphore.available_permits(), 1);
    }

    #[test]
    fn resize_obeys_generation_and_preserves_backoff() {
        let flow = SwarmFlow::new(64, TUNING);
        flow.resize(2, 1500);
        flow.resize(1, 64);
        assert_eq!(flow.semaphore.available_permits(), 1500);
        flow.on_rate_limited(Instant::now());
        flow.resize(3, 2048);
        assert_eq!(flow.semaphore.available_permits(), 750);
        flow.resize(4, 32);
        assert_eq!(flow.semaphore.available_permits(), 32);
    }

    #[test]
    fn process_flow_is_one_shared_instance() {
        // The chat-fleet contract: every opting-in launch in the process
        // acquires the SAME controller, so a shrink anywhere is felt
        // everywhere. Registry identity is the whole mechanism.
        let config = config::SwarmConfig::default();
        let a = process_flow(&config, 0);
        let b = process_flow(&config, 0);
        assert!(
            Arc::ptr_eq(&a, &b),
            "process_flow must return the shared instance"
        );
        assert_eq!(a.stats().max, config.max_workers as usize);
    }
}
