//! Provider failover bookkeeping shared by every dispatch ladder.
//!
//! One process-wide health map: a dispatch that ends in a provider-suspicion
//! error trips its profile's entry, and [`FailoverBreaker::order`] demotes
//! tripped profiles to the back of the ladder for [`BREAKER_TTL`]. Without
//! this memory every ladder is rebuilt from config alone, so a profile that
//! hard-failed five minutes ago is tried first again and the operator pays
//! the same provider-timeout bill on every send (a dead primary costs ~181 s
//! per launch — 60 s timeout × 3 retries — on every consecutive launch).
//!
//! Process-local by design: a restart forgets everything, which is exactly
//! the "maybe it recovered" reset. Failure recording is the caller's job —
//! only [`crate::error::Error`] classes the dispatch layer already treats as
//! failover-eligible should trip an entry.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

/// How long a failed dispatch keeps a profile demoted to the back of the
/// failover ladder. Long enough to cover a provider brownout across
/// consecutive sends, short enough that a recovered profile is trusted again
/// quickly.
pub const BREAKER_TTL: TimeDelta = TimeDelta::minutes(10);

/// How long a quota-limited profile stays parked at the back of the ladder.
/// Quota windows run for hours and the error body's reset timestamp is
/// provider-clock with no timezone, so an honest park is a bounded TTL —
/// long enough to skip most of a short window, short enough that a long
/// window is probed hourly instead of abandoned overnight.
pub const QUOTA_PARK_TTL: TimeDelta = TimeDelta::minutes(60);

/// Upper bound on a quota park, so a misbehaving clock or a pathological
/// window cannot park a profile past the point where probing it again is
/// the only way to learn the window actually rolled.
pub const MAX_QUOTA_PARK_TTL: TimeDelta = TimeDelta::hours(6);

/// Rounds a dispatch ladder may walk before the turn gives up. Round 1 is the
/// ladder as configured; every later round re-walks it after a backoff, so a
/// provider that recovers mid-turn is reached instead of the turn dying on
/// its first walk. Defaults to **2** — one recovery attempt.
pub const DEFAULT_MAX_ROUNDS: usize = 2;
pub const MIN_MAX_ROUNDS: usize = 1;
pub const MAX_MAX_ROUNDS: usize = 4;

/// Base of the between-round backoff, doubling per round (5s, 10s, 20s …).
pub const DEFAULT_ROUND_BACKOFF_BASE_SECONDS: u64 = 5;
/// Ceiling on a single between-round sleep.
pub const DEFAULT_ROUND_BACKOFF_CAP_SECONDS: u64 = 60;
/// Hard ceiling on any configured backoff, so no setting can strand a turn.
pub const MAX_ROUND_BACKOFF_SECONDS: u64 = 600;

/// How a dispatch ladder cycles: how many times it walks, and how long it
/// waits between walks. The sleep rides the ladder, not the provider call —
/// the provider's own retry ladder already backs off inside one attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundPolicy {
    pub max_rounds: usize,
    pub backoff_base_seconds: u64,
    pub backoff_cap_seconds: u64,
}

impl Default for RoundPolicy {
    fn default() -> Self {
        Self {
            max_rounds: DEFAULT_MAX_ROUNDS,
            backoff_base_seconds: DEFAULT_ROUND_BACKOFF_BASE_SECONDS,
            backoff_cap_seconds: DEFAULT_ROUND_BACKOFF_CAP_SECONDS,
        }
    }
}

impl RoundPolicy {
    /// Clamp a configured policy into the supported range. The base may never
    /// exceed the cap, so a mis-set pair cannot invert the schedule.
    pub fn effective(self) -> Self {
        let cap = self.backoff_cap_seconds.clamp(1, MAX_ROUND_BACKOFF_SECONDS);
        Self {
            max_rounds: self.max_rounds.clamp(MIN_MAX_ROUNDS, MAX_MAX_ROUNDS),
            backoff_base_seconds: self.backoff_base_seconds.min(cap),
            backoff_cap_seconds: cap,
        }
    }

    /// Equal-jitter sleep before re-walking for `round` (1-based; round 1 is
    /// the configured ladder and never sleeps). Nominal is
    /// `base * 2^(round-2)`, capped by `backoff_cap_seconds`; the draw is
    /// uniform in `[nominal/2, nominal]` so concurrent ladders — a swarm wave,
    /// a router cohort — do not retry in lockstep.
    pub fn backoff(self, round: usize) -> Duration {
        if round <= 1 {
            // The configured ladder is walked immediately; only a re-walk waits.
            return Duration::ZERO;
        }
        let policy = self.effective();
        let step = (round - 2).min(31) as u32;
        let nominal = policy
            .backoff_base_seconds
            .saturating_mul(1u64 << step)
            .min(policy.backoff_cap_seconds);
        jittered_seconds(nominal)
    }

    /// Whether one more round fits the turn's remaining wall clock. `spent` is
    /// the ladder's elapsed time and `last_round` what the previous round
    /// actually cost. Measured rather than estimated from profile timeouts:
    /// the common failure is a fast 429/5xx, and a worst-case estimate built
    /// from timeouts would refuse rounds that comfortably fit.
    pub fn round_fits(self, spent: Duration, last_round: Duration, turn_budget: Duration) -> bool {
        self.effective().max_rounds > 1
            && spent
                .saturating_add(last_round)
                .saturating_add(self.backoff(2))
                <= turn_budget
    }
}

/// One dispatch ladder's cycling state. Round 1 is the ladder as resolved;
/// each later round re-walks it — re-resolving the candidates, so the breaker's
/// health ordering and the last-known-good promotion both apply — after an
/// equal-jitter backoff. A provider that recovers mid-turn is therefore reached
/// instead of the turn dying on its first pass.
///
/// Lives here rather than in the fleet because every ladder that shares the
/// breaker cycles by the same policy: the fleet dispatch, the swarm planner
/// launch walk, and the consult walk.
pub struct RoundWalk {
    policy: RoundPolicy,
    budget: std::time::Duration,
    started: std::time::Instant,
    round: usize,
}

impl RoundWalk {
    pub fn new(policy: RoundPolicy, budget: std::time::Duration) -> Self {
        Self {
            policy,
            budget,
            started: std::time::Instant::now(),
            round: 1,
        }
    }

    /// The round the caller is currently walking (1-based).
    pub fn round(&self) -> usize {
        self.round
    }

    /// The ladder's total elapsed time.
    pub fn spent(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    /// Advance to the next round, returning the backoff to sleep first, or
    /// `None` when the ladder is done. A round the turn's remaining wall clock
    /// cannot hold is never started, so cycling cannot push a turn past the
    /// watchdog that bounds the turn itself.
    pub fn next_round(&mut self, round_cost: std::time::Duration) -> Option<std::time::Duration> {
        if self.round >= self.policy.max_rounds
            || !self
                .policy
                .round_fits(self.spent(), round_cost, self.budget)
        {
            return None;
        }
        self.round += 1;
        Some(self.policy.backoff(self.round))
    }
}

/// Equal jitter drawn from the nanosecond clock. `shared` carries no RNG
/// dependency (its dependency spine is allowlist-enforced), and clock-derived
/// jitter is enough for the property that matters here: concurrent callers do
/// not sleep for identical durations.
fn jittered_seconds(nominal: u64) -> Duration {
    if nominal == 0 {
        return Duration::ZERO;
    }
    let half = nominal / 2;
    let span = nominal - half;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::from(elapsed.subsec_nanos()))
        .unwrap_or(0);
    Duration::from_secs(half + (nanos % (span + 1)))
}

/// The gateway/runtime-wide breaker. A `OnceLock` static rather than a state
/// struct field: breaker bookkeeping is process-wide health memory, not
/// session or runtime state, and every dispatch must see the same map.
///
/// The maps recover by value on poison (`PoisonError::into_inner`): they are
/// plain TTL'd timestamp bookkeeping with no cross-lock invariants, so a
/// panic while one is held must degrade one entry, never brick dispatch
/// health for the process's remaining life.
pub fn global() -> &'static FailoverBreaker {
    static BREAKER: OnceLock<FailoverBreaker> = OnceLock::new();
    BREAKER.get_or_init(FailoverBreaker::default)
}

/// Why a profile is parked. A quota window and a rejected credential are both
/// stable refusals that a resend cannot fix, but they need different operator
/// moves, so the park carries the class to the refusal text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkClass {
    /// The provider's usage window is spent (429 quota / exhausted balance).
    Quota,
    /// The provider rejected the profile's credential (401/403).
    Auth,
}

impl ParkClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quota => "quota",
            Self::Auth => "auth",
        }
    }
}

/// One active park: the instant it lifts plus the class that opened it.
#[derive(Debug, Clone, Copy)]
struct QuotaPark {
    until: DateTime<Utc>,
    class: ParkClass,
}

/// Profile name -> last failure timestamp. A success clears the entry so one
/// recovery immediately restores the configured order. A quota-limited
/// profile additionally carries a park entry — an ordered demotion that
/// outlives [`BREAKER_TTL`] for as long as the provider's usage window runs.
#[derive(Default)]
pub struct FailoverBreaker {
    failures: std::sync::Mutex<HashMap<String, DateTime<Utc>>>,
    quota_parks: std::sync::Mutex<HashMap<String, QuotaPark>>,
    /// Profile name -> last time it served a dispatch. Distinct from
    /// `failures`: a success clears the failure entry, so the health map alone
    /// cannot answer "which profile was working most recently" — the question a
    /// cycling ladder asks when it re-walks.
    last_success: std::sync::Mutex<HashMap<String, DateTime<Utc>>>,
}

impl FailoverBreaker {
    pub fn record_failure(&self, profile: &str) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(profile.to_string(), Utc::now());
    }

    /// Park a quota-limited profile for [`QUOTA_PARK_TTL`]. The provider's
    /// reset timestamp is provider-clock with no timezone, so no absolute
    /// time is trusted here; repeated quota errors keep the later expiry,
    /// capped so a pathological window is still probed on a cadence.
    pub fn record_quota_park(&self, profile: &str) {
        self.record_park(profile, ParkClass::Quota);
    }

    /// Park a profile the provider refused on credentials. Same bounded TTL:
    /// a rejected credential stays rejected, so a resend buys a full provider
    /// round-trip to learn the same thing.
    pub fn record_auth_park(&self, profile: &str) {
        self.record_park(profile, ParkClass::Auth);
    }

    fn record_park(&self, profile: &str, class: ParkClass) {
        let now = Utc::now();
        let mut parks = self
            .quota_parks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let until = now + QUOTA_PARK_TTL;
        let cap = now + MAX_QUOTA_PARK_TTL;
        let next = parks
            .get(profile)
            .map(|existing| until.max(existing.until.min(cap)))
            .unwrap_or(until);
        parks.insert(profile.to_string(), QuotaPark { until: next, class });
    }

    /// A success clears the failure and park entries so one recovery
    /// immediately restores the configured order, and stamps `last_success` so
    /// a cycling ladder can prefer what last worked.
    pub fn record_success(&self, profile: &str) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(profile);
        self.quota_parks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(profile);
        self.last_success
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(profile.to_string(), Utc::now());
    }

    /// Move the most recently successful candidate to the front of `candidates`
    /// — the "go back to what was working" rule for a re-walk. Candidates that
    /// are currently demoted are never promoted: a profile that served an hour
    /// ago and then failed is in both maps, and health has to win, or the
    /// promotion would re-front the very profile the demotion just pulled for
    /// the timeout bill. Returns the reordered ladder plus the promoted name
    /// for the dispatch log.
    pub fn promote_recent_success(&self, candidates: &[String]) -> (Vec<String>, Option<String>) {
        let successes = self
            .last_success
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Utc::now();
        let promoted = candidates
            .iter()
            .filter(|name| !self.is_tripped(name, now) && !self.is_quota_parked(name, now))
            .filter_map(|name| successes.get(name).map(|at| (name, at)))
            .max_by_key(|(_, at)| **at)
            .map(|(name, _)| name.clone());
        drop(successes);
        let Some(promoted) = promoted else {
            return (candidates.to_vec(), None);
        };
        let mut ordered = vec![promoted.clone()];
        ordered.extend(candidates.iter().filter(|name| **name != promoted).cloned());
        (ordered, Some(promoted))
    }

    /// True while the profile's entry is inside [`BREAKER_TTL`].
    pub fn is_tripped(&self, profile: &str, now: DateTime<Utc>) -> bool {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile)
            .is_some_and(|failed_at| now.signed_duration_since(*failed_at) < BREAKER_TTL)
    }

    /// True while the profile's quota park is active.
    pub fn is_quota_parked(&self, profile: &str, now: DateTime<Utc>) -> bool {
        self.quota_parks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile)
            .is_some_and(|park| park.until > now)
    }

    /// The active park for one profile: when it lifts and what class of
    /// refusal opened it. This is what a pinned send reports, so the operator
    /// reads a reset time and a reason instead of a provider 429.
    pub fn park(&self, profile: &str, now: DateTime<Utc>) -> Option<(DateTime<Utc>, ParkClass)> {
        self.quota_parks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile)
            .filter(|park| park.until > now)
            .map(|park| (park.until, park.class))
    }

    /// Order a candidate ladder: healthy candidates keep the caller's order
    /// (primary first, then configured chain order), tripped or quota-parked
    /// candidates move to the back preserving their relative order. Returns
    /// the ordered ladder plus the demoted names (for the dispatch log).
    pub fn order(&self, candidates: &[String]) -> (Vec<String>, Vec<String>) {
        let now = Utc::now();
        let demoted_names: HashSet<String> = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, failed_at)| now.signed_duration_since(**failed_at) < BREAKER_TTL)
            .map(|(name, _)| name.clone())
            .chain(
                self.quota_parks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter(|(_, park)| park.until > now)
                    .map(|(name, _)| name.clone()),
            )
            .collect();
        let demoted: Vec<String> = candidates
            .iter()
            .filter(|name| demoted_names.contains(name.as_str()))
            .cloned()
            .collect();
        let mut ordered: Vec<String> = candidates
            .iter()
            .filter(|name| !demoted_names.contains(name.as_str()))
            .cloned()
            .collect();
        ordered.extend(demoted.iter().cloned());
        (ordered, demoted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ladder(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn round_policy_clamps_base_to_cap_and_rounds_to_range() {
        let policy = RoundPolicy {
            max_rounds: 99,
            backoff_base_seconds: 900,
            backoff_cap_seconds: 30,
        }
        .effective();
        assert_eq!(policy.max_rounds, MAX_MAX_ROUNDS);
        assert_eq!(policy.backoff_cap_seconds, 30);
        assert_eq!(
            policy.backoff_base_seconds, 30,
            "a base above the cap inverts the schedule and must be pulled down to it"
        );

        let floor = RoundPolicy {
            max_rounds: 0,
            backoff_base_seconds: 0,
            backoff_cap_seconds: 0,
        }
        .effective();
        assert_eq!(floor.max_rounds, MIN_MAX_ROUNDS);
        assert_eq!(floor.backoff_cap_seconds, 1);
        assert_eq!(floor.backoff_base_seconds, 0);
    }

    #[test]
    fn round_backoff_doubles_from_the_base_and_saturates_at_the_cap() {
        let policy = RoundPolicy::default();
        let seconds = |round: usize| policy.backoff(round).as_secs();
        // Round 1 is the configured ladder — no sleep before the first walk.
        assert_eq!(seconds(1), 0, "the first round never backs off");
        // Equal jitter: [nominal/2, nominal] for nominal 5, 10, 20, 40 …
        assert!((2..=5).contains(&seconds(2)), "got {}", seconds(2));
        assert!((5..=10).contains(&seconds(3)), "got {}", seconds(3));
        assert!((10..=20).contains(&seconds(4)), "got {}", seconds(4));
        // 5 * 2^5 = 160 nominal, capped to 60 → [30, 60].
        assert!((30..=60).contains(&seconds(7)), "got {}", seconds(7));
    }

    #[test]
    fn round_fits_refuses_a_round_the_turn_budget_cannot_hold() {
        let policy = RoundPolicy::default();
        let budget = Duration::from_secs(1800);
        // A fast first round leaves room for a second.
        assert!(policy.round_fits(Duration::from_secs(90), Duration::from_secs(90), budget));
        // A first round that ate most of the turn must not start another.
        assert!(!policy.round_fits(Duration::from_secs(1700), Duration::from_secs(1700), budget));
        // A single-round policy never claims another round fits.
        let one_round = RoundPolicy {
            max_rounds: 1,
            ..RoundPolicy::default()
        };
        assert!(!one_round.round_fits(Duration::ZERO, Duration::ZERO, budget));
    }

    #[test]
    fn promote_recent_success_moves_the_last_winner_first() {
        let breaker = FailoverBreaker::default();
        breaker.record_success("beta");
        let names = ladder(&["primary", "beta", "gamma"]);
        let (ordered, promoted) = breaker.promote_recent_success(&names);
        assert_eq!(ordered, ladder(&["beta", "primary", "gamma"]));
        assert_eq!(promoted, Some("beta".to_string()));

        // The most recent winner outranks an older one.
        breaker.record_success("gamma");
        let (ordered, promoted) = breaker.promote_recent_success(&names);
        assert_eq!(ordered, ladder(&["gamma", "primary", "beta"]));
        assert_eq!(promoted, Some("gamma".to_string()));
    }

    #[test]
    fn promote_recent_success_is_inert_without_a_known_winner() {
        let breaker = FailoverBreaker::default();
        let names = ladder(&["primary", "beta"]);
        let (ordered, promoted) = breaker.promote_recent_success(&names);
        assert_eq!(ordered, names);
        assert_eq!(promoted, None);
    }

    #[test]
    fn a_poisoned_lock_does_not_brick_the_breaker() {
        // A panic while a breaker map is held poisons its mutex. The maps
        // are plain timestamp bookkeeping, so every later dispatch must
        // recover the guard by value and keep working — not panic forever.
        let breaker = FailoverBreaker::default();
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = breaker.failures.lock().unwrap();
            panic!("poison the failures map");
        }));
        assert!(poisoned.is_err(), "the probe panic must have happened");

        breaker.record_failure("primary");
        assert!(breaker.is_tripped("primary", Utc::now()));
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "beta"]));
        assert_eq!(demoted, vec!["primary".to_string()]);
        assert_eq!(ordered, ladder(&["beta", "primary"]));
        breaker.record_success("primary");
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "beta"]));
        assert!(demoted.is_empty());
        assert_eq!(ordered, ladder(&["primary", "beta"]));
    }

    #[test]
    fn a_demoted_profile_is_never_promoted_over_health() {
        // The profile served, then failed. Both maps hold it; health must win,
        // or the promotion re-fronts the profile the demotion just pulled.
        let breaker = FailoverBreaker::default();
        breaker.record_success("beta");
        breaker.record_failure("beta");
        let names = ladder(&["primary", "beta", "gamma"]);
        let (ordered, promoted) = breaker.promote_recent_success(&names);
        assert_eq!(
            ordered, names,
            "a tripped profile stays where health ordering put it"
        );
        assert_eq!(promoted, None);

        // A quota park is the same verdict on a longer clock.
        let parked = FailoverBreaker::default();
        parked.record_success("beta");
        parked.record_quota_park("beta");
        let (ordered, promoted) = parked.promote_recent_success(&names);
        assert_eq!(ordered, names);
        assert_eq!(promoted, None);

        // The next-most-recent healthy success takes the promotion instead.
        breaker.record_success("gamma");
        let (ordered, promoted) = breaker.promote_recent_success(&names);
        assert_eq!(ordered, ladder(&["gamma", "primary", "beta"]));
        assert_eq!(promoted, Some("gamma".to_string()));
    }

    #[test]
    fn round_walk_cycles_then_stops_at_the_round_count() {
        let walk = RoundWalk::new(RoundPolicy::default(), std::time::Duration::from_secs(1800));
        assert_eq!(walk.round(), 1, "round 1 is the configured ladder");
        // Round 1 succeeded: no further round.
        let mut walk = walk;
        assert!(walk
            .next_round(std::time::Duration::from_secs(90))
            .is_some());
        assert_eq!(walk.round(), 2);
        // A two-round policy offers no third.
        assert!(walk
            .next_round(std::time::Duration::from_secs(90))
            .is_none());
        assert_eq!(walk.round(), 2, "a refused round is not counted");
    }

    #[test]
    fn round_walk_refuses_a_round_the_budget_cannot_hold() {
        // A first round that ate the whole turn leaves nothing for a re-walk,
        // whatever the round count says.
        let budget = std::time::Duration::from_secs(1800);
        let mut walk = RoundWalk::new(RoundPolicy::default(), budget);
        assert!(
            walk.next_round(budget).is_none(),
            "a round costing the entire budget must not be followed by another"
        );
    }

    #[test]
    fn healthy_ladder_keeps_caller_order() {
        let breaker = FailoverBreaker::default();
        let candidates = ladder(&["primary", "beta", "gamma"]);
        let (ordered, demoted) = breaker.order(&candidates);
        assert_eq!(ordered, candidates);
        assert!(demoted.is_empty());
    }

    #[test]
    fn tripped_profile_moves_to_the_back() {
        let breaker = FailoverBreaker::default();
        breaker.record_failure("beta");
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "beta", "gamma"]));
        assert_eq!(ordered, ladder(&["primary", "gamma", "beta"]));
        assert_eq!(demoted, vec!["beta".to_string()]);
    }

    #[test]
    fn success_clears_the_entry_and_restores_order() {
        let breaker = FailoverBreaker::default();
        breaker.record_failure("beta");
        breaker.record_success("beta");
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "beta", "gamma"]));
        assert_eq!(ordered, ladder(&["primary", "beta", "gamma"]));
        assert!(demoted.is_empty());
    }

    #[test]
    fn global_breaker_is_shared_and_mutable() {
        let breaker = global();
        breaker.record_failure("probe-once");
        assert!(breaker.is_tripped("probe-once", Utc::now()));
        breaker.record_success("probe-once");
        assert!(!breaker.is_tripped("probe-once", Utc::now()));
    }

    #[test]
    fn expired_entry_is_not_tripped() {
        let breaker = FailoverBreaker::default();
        breaker.record_failure("old");
        // Backdate past the TTL by rewriting the map directly through the
        // public record path plus a TTL-sized sleep is too slow; instead
        // exercise the predicate with a now far in the future.
        let later = Utc::now() + BREAKER_TTL + TimeDelta::seconds(1);
        assert!(!breaker.is_tripped("old", later));
    }

    #[test]
    fn f1_a_park_reports_its_class_and_reset() {
        let breaker = FailoverBreaker::default();
        breaker.record_auth_park("acct");
        let (until, class) = breaker
            .park("acct", Utc::now())
            .expect("an auth park is active");
        assert_eq!(class, ParkClass::Auth);
        assert!(until > Utc::now());
        // Same bounded TTL as the quota class: a rejected credential is probed
        // again on a cadence instead of being abandoned for a whole shift.
        assert!(until <= Utc::now() + MAX_QUOTA_PARK_TTL);
        assert!(breaker.is_quota_parked("acct", Utc::now()));

        // A success clears the park and its class, exactly like the breaker.
        breaker.record_success("acct");
        assert_eq!(breaker.park("acct", Utc::now()), None);
        assert!(!breaker.is_quota_parked("acct", Utc::now()));
    }

    #[test]
    fn quota_parked_profile_demotes_until_the_park_expires() {
        let breaker = FailoverBreaker::default();
        breaker.record_quota_park("limited");
        // Immediately after parking, the profile rides the back of the
        // ladder instead of eating the same usage window again.
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "limited"]));
        assert_eq!(ordered, ladder(&["primary", "limited"]));
        assert_eq!(demoted, vec!["limited".to_string()]);
        assert!(breaker.is_quota_parked("limited", Utc::now()));

        // Past the park (QUOTA_PARK_TTL + a nudge) the ladder restores —
        // expiry is readable directly because `order` reads the wall clock.
        let later = Utc::now() + QUOTA_PARK_TTL + TimeDelta::minutes(5);
        assert!(!breaker.is_quota_parked("limited", later));
    }

    #[test]
    fn quota_park_survives_a_breaker_ttl_expiry() {
        // The point of the park: a quota window outlives BREAKER_TTL, so the
        // plain failure entry expiring must not silently re-promote a
        // profile the provider is still refusing.
        let breaker = FailoverBreaker::default();
        breaker.record_quota_park("limited");
        let after_breaker = Utc::now() + BREAKER_TTL + TimeDelta::minutes(5);
        assert!(!breaker.is_tripped("limited", after_breaker));
        assert!(breaker.is_quota_parked("limited", after_breaker));
        let (ordered, _) = breaker.order(&ladder(&["primary", "limited"]));
        assert_eq!(ordered, ladder(&["primary", "limited"]));
    }

    #[test]
    fn success_clears_a_quota_park() {
        let breaker = FailoverBreaker::default();
        breaker.record_quota_park("limited");
        breaker.record_success("limited");
        assert!(!breaker.is_quota_parked("limited", Utc::now()));
        let (ordered, demoted) = breaker.order(&ladder(&["primary", "limited"]));
        assert_eq!(ordered, ladder(&["primary", "limited"]));
        assert!(demoted.is_empty());
    }
}
