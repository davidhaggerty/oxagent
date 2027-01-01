//! The run's hold/gate ledger and the gate registry.
//!
//! [`HoldState`] carries the mutable per-run gate bookkeeping the reasoning
//! loop needs across iterations — retry budgets, thrash tripwires, one-shot
//! hold flags — in one place that rides `RunState`, so an executing run's
//! spent holds are inspectable instead of living only in stack locals.
//!
//! [`HOLD_GATES`] is the gate registry: one row per gate in the nudge/hold
//! family, declaring the posture tier it requires. The posture dial
//! (`handholding | balanced | trusted`) reads this table to decide which
//! gates may fire; the drift-guard tests below pin every `oxloop.*nudge`
//! emission to a registered gate so a future gate cannot silently ignore
//! the dial. Rows with `event: ""` act purely by injecting into the next
//! request and carry no dedicated event.

use super::*;

/// The most-trusting posture at which a gate may still fire.
///
/// A session's posture intervenes most at `handholding` and least at
/// `trusted`; a gate fires only when the session posture intervenes at
/// least as much as the gate's tier (`handholding` arms every tier,
/// `balanced` arms `Trusted` and `Balanced`, `trusted` arms `Trusted`
/// alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateTier {
    /// Legibility and transport-class recovery — fires in every posture.
    Trusted,
    /// Fires through `balanced`; a `trusted` run never fires it.
    Balanced,
    /// Handholding-only — micromanagement the other tiers drop.
    Handholding,
}

impl GateTier {
    /// Armed iff the session posture intervenes at least as much as this
    /// tier requires: handholding arms every tier, balanced arms
    /// `{Trusted, Balanced}`, trusted arms `Trusted` alone.
    pub(crate) fn arms_at(self, posture: config::Posture) -> bool {
        fn rank(tier: GateTier) -> u8 {
            match tier {
                GateTier::Handholding => 3,
                GateTier::Balanced => 2,
                GateTier::Trusted => 1,
            }
        }
        let posture_rank = match posture {
            config::Posture::Handholding => 3,
            config::Posture::Balanced => 2,
            config::Posture::Trusted => 1,
        };
        posture_rank >= rank(self)
    }
}

/// One gate registry row: identity, the `oxloop.*` event that witnesses it
/// firing (empty when the gate injects without a dedicated event), and the
/// posture tier it requires.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GateSpec {
    pub(crate) id: &'static str,
    /// The witnessing `oxloop.*` event (empty when the gate injects without
    /// one). The posture dial resolves a gate on `id` and `tier`, so this
    /// column exists for the registry-vs-emission drift guards in this
    /// module — nothing outside the test build reads it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) event: &'static str,
    pub(crate) tier: GateTier,
}

/// The nudge/hold family as declared data — the gate × tier matrix as a
/// table the runner reads. The never-posture-gated machinery (iteration
/// budget + reconcile turn, approvals, sandbox, plan mode's clamp,
/// checkpoints, compaction itself) is deliberately absent: the dial governs
/// nudges and holds only.
pub(crate) const HOLD_GATES: &[GateSpec] = &[
    GateSpec {
        id: "pressure_nudge",
        event: "",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "planning_nudge",
        event: "",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "inspection_action_phase",
        event: "oxloop.inspection.action_phase",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "inspection_guard",
        event: "oxloop.inspection.nudge",
        tier: GateTier::Balanced,
    },
    // Host-environment archaeology: read-only probes of machine state the run
    // cannot reconfigure. Its own gate id so an operator can mute it without
    // disarming the inspection guard.
    GateSpec {
        id: "environment_probe_nudge",
        event: "oxloop.environment.probe_nudge",
        tier: GateTier::Balanced,
    },
    // The delegation nudge shares the inspection guard's tier: a Balanced
    // steer, silent under trusted (scored cells pin trusted, so a scored
    // run never carries it).
    GateSpec {
        id: "delegation_nudge",
        event: "oxloop.delegation.nudge",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "repeated_failure_thrash",
        event: "oxloop.repeated_tool_failure.nudge",
        tier: GateTier::Balanced,
    },
    // Failure-CLASS stalls (one wall retried with different flags) arm at every
    // posture: a class failing the same way three times is never evidence of
    // progress, so the dial has nothing to trade off — an operator pin still
    // outranks it.
    GateSpec {
        id: "failure_signature_thrash",
        event: "oxloop.failure_signature.nudge",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "repeated_success_thrash",
        event: "oxloop.repeated_tool_success.nudge",
        tier: GateTier::Balanced,
    },
    // Balanced arms the tool-required hold only on a confident work-shape
    // ask (action verb, no `?` anywhere); trusted honors prose-only answers.
    GateSpec {
        id: "tool_required_hold",
        event: "oxloop.tool_required.nudge",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "completion_gate",
        event: "oxloop.completion_gate.nudge",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "verification_nudge",
        event: "oxloop.verification.nudge",
        tier: GateTier::Balanced,
    },
    // Handholding-only: a prose-shape heuristic the other tiers distrust.
    GateSpec {
        id: "narration_nudge",
        event: "oxloop.narration.nudge",
        tier: GateTier::Handholding,
    },
    // Handholding-only: re-asking for an approval that already happened is
    // autonomy micromanagement.
    GateSpec {
        id: "post_approval_hold",
        event: "oxloop.plan_mode.execution_nudge",
        tier: GateTier::Handholding,
    },
    // Per-provider opt-in already gates this; the posture never widens it.
    GateSpec {
        id: "leaked_markup_recovery",
        event: "oxloop.tool_markup.nudge",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "output_guard",
        event: "oxloop.output_guard.truncated",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "empty_response_retry",
        event: "oxloop.empty_response.retry",
        tier: GateTier::Trusted,
    },
    // A spent per-attempt silence budget: the run is still alive and the retry
    // has to be told to resume the plan rather than restart it, so every
    // posture carries it.
    GateSpec {
        id: "turn_watchdog_nudge",
        event: "oxloop.turn_watchdog.nudge",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "malformed_args_retry",
        event: "oxloop.tool_argument.retry",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "overflow_recovery",
        event: "oxloop.compaction.overflow",
        tier: GateTier::Trusted,
    },
    // Trusted relies on overflow recovery + compaction for the resource
    // reality and never injects the exhausted-context fallback.
    GateSpec {
        id: "exhausted_context_fallback",
        event: "oxloop.context.exhausted",
        tier: GateTier::Balanced,
    },
    GateSpec {
        id: "degenerate_reasoning_watch",
        event: "oxloop.reasoning.degenerate",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "truncation_pressure_hint",
        event: "oxloop.tool_output.truncation_pressure",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "budget_death_diagnostic",
        event: "oxloop.budget.unverified_edits",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "request_shrunk_watch",
        event: "oxloop.request.shrunk",
        tier: GateTier::Trusted,
    },
    GateSpec {
        id: "task_anchor",
        event: "",
        tier: GateTier::Balanced,
    },
    // Approval machinery, not a nudge — fires in every posture.
    GateSpec {
        id: "plan_approval_gate",
        event: "",
        tier: GateTier::Trusted,
    },
    // Swarm correctness — fires in every posture.
    GateSpec {
        id: "background_drain",
        event: "",
        tier: GateTier::Trusted,
    },
    // Duplicate-execution safety — a failed mutation may still have applied,
    // so it fires in every posture.
    GateSpec {
        id: "mutation_reissue_watch",
        event: "oxloop.mutation_reissue.nudge",
        tier: GateTier::Trusted,
    },
];

/// The trusted-tier advisory thrash ladder (A4.2): one chain of
/// consecutive identical calls per fingerprint family, advanced over each
/// turn's fingerprints. Reminders fire exactly at 3, 5, and 8 repeats —
/// gentle at the first threshold, detailed after — and never hold, cap,
/// strip a schema, or consult. A different call resets the chain (and a
/// claimed user turn resets both chains).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct AdvisoryLadder {
    chain: Option<(String, u64)>,
    count: u32,
}

impl AdvisoryLadder {
    /// Advance over one turn's fingerprints (each entry is one call):
    /// matching entries extend the chain, a different fingerprint starts
    /// a new one. Returns the count plus the fingerprint that crossed
    /// when this turn just crossed 3, 5, or 8 — the monotone per-chain
    /// count makes each threshold fire once, and the fingerprint names
    /// the call the detailed advisory is about.
    pub(crate) fn advance(
        &mut self,
        fingerprints: &[(String, u64)],
    ) -> Option<(u32, (String, u64))> {
        let mut crossed = None;
        for fingerprint in fingerprints {
            match &self.chain {
                Some(current) if current == fingerprint => {
                    self.count = self.count.saturating_add(1);
                }
                _ => {
                    self.chain = Some(fingerprint.clone());
                    self.count = 1;
                }
            }
            if matches!(self.count, 3 | 5 | 8) {
                crossed = Some((self.count, fingerprint.clone()));
            }
        }
        crossed
    }

    pub(crate) fn reset(&mut self) {
        self.chain = None;
        self.count = 0;
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> u32 {
        self.count
    }
}

/// How far the context-pressure nudge has escalated. One shot per tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PressureNudgeTier {
    Warn,
    Critical,
}

/// Per-run mutable state for the loop's hold/gate family.
///
/// Consecutive host-environment probe calls (read-only, aimed outside the
/// workspace at host state) with no workspace mutation between them before the
/// one bounded steer fires.
pub(crate) const HOST_PROBE_NUDGE_AFTER: usize = 3;
/// How many probe samples the nudge names back to the model.
pub(crate) const MAX_HOST_PROBE_SAMPLES: usize = 4;
/// Probe steers per run: enough to break one archaeology streak twice, never a
/// hard block and never a new approval prompt.
pub(crate) const MAX_HOST_PROBE_NUDGES: u8 = 2;

/// The host-environment probe guard: a live run cannot reconfigure the machine
/// under itself, so a model reading `~/.cargo`, `$CARGO_HOME` or `printenv` is
/// chasing an environment failure it cannot fix (live 2026-11-28: one offline
/// `cargo check` sent a child into 15 iterations of `~/.cargo` archaeology
/// while its edits sat unverified). The inspection guard misses this shape: a
/// fresh `~/.cargo` path is fresh evidence, and each failed lint reset its
/// streak.
///
/// In-loop state only — a restart starts the count over rather than resuming a
/// stale clock, so every field stays off the serialized `HoldState`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct HostProbeGuard {
    /// Probe calls since the last workspace mutation.
    #[serde(skip)]
    pub(crate) streak: usize,
    /// Steers already spent this run.
    #[serde(skip)]
    pub(crate) nudges: u8,
    /// Paths/commands sampled since the last mutation, oldest first, capped at
    /// [`MAX_HOST_PROBE_SAMPLES`] — what the steer names to the model.
    #[serde(skip)]
    pub(crate) sampled: Vec<String>,
}

impl HostProbeGuard {
    /// One full tool batch landed: its probe calls join the streak, and their
    /// sampled paths ride along for the steer's prose.
    pub(crate) fn note_probes(&mut self, samples: &[String]) {
        self.streak = self.streak.saturating_add(samples.len());
        for sample in samples {
            if self.sampled.len() >= MAX_HOST_PROBE_SAMPLES {
                break;
            }
            if !self.sampled.contains(sample) {
                self.sampled.push(sample.clone());
            }
        }
    }

    /// A workspace mutation (or a progress-making command) landed: the streak
    /// is over, exactly as progress resets the inspection guard.
    pub(crate) fn note_progress(&mut self) {
        self.streak = 0;
        self.sampled.clear();
    }

    pub(crate) fn should_nudge(&self) -> bool {
        self.streak >= HOST_PROBE_NUDGE_AFTER && self.nudges < MAX_HOST_PROBE_NUDGES
    }

    /// Spend one steer: the streak restarts, so the next one needs its own
    /// run of probes rather than firing again on the next turn.
    pub(crate) fn note_nudged(&mut self) {
        self.nudges = self.nudges.saturating_add(1);
        self.streak = 0;
        self.sampled.clear();
    }
}

/// Serializes onto `RunState` so an executing run's spent holds are
/// inspectable; the one field carrying a clock anchor is `serde(skip)` —
/// elapsed time is only meaningful while the loop runs.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HoldState {
    /// The run's loop clock, armed once when the run's hold state is
    /// created and never serialized — elapsed time is only meaningful
    /// while the loop runs. The pressure nudges read it so the model can
    /// pace against a clock it cannot otherwise see.
    #[serde(skip)]
    pub(crate) run_started: Option<std::time::Instant>,
    /// The delegation nudge already fired for this run — the nudge is once
    /// per run by contract (a steer, not a ladder), so this flag is the
    /// whole budget.
    pub(crate) delegation_nudged: bool,
    /// The parallel-work advisory already fired for this run. Same once-per-run
    /// contract as `delegation_nudged`: it is advice, not a ladder, and the
    /// model either takes it or continues serially.
    pub(crate) parallel_delegation_advised: bool,
    /// Empty-response retry budget (the retry site caps it at 2 with
    /// escalating backoff): how many consecutive empty provider responses
    /// this run has already re-prompted.
    pub(crate) empty_final_retries: u8,
    /// Closed reasoning-only turns that received a continuation request. They
    /// spend regular iterations, not the empty-response retry budget.
    #[serde(default)]
    pub(crate) reasoning_runaway_turns: u8,
    /// Sum of reported reasoning tokens across continuation requests.
    #[serde(default)]
    pub(crate) reasoning_runaway_tokens: u64,
    /// Turns the wall-clock watchdog (`[agent.loop] max_turn_seconds`) aborted
    /// and the runner re-prompted. A per-attempt budget, not a run verdict:
    /// the count sizes the escalating directive and nothing else.
    #[serde(default)]
    pub(crate) turn_watchdog_retries: u8,
    /// Malformed tool-argument retry budget. Weak-tool-adherence models
    /// occasionally emit invalid JSON when an argument embeds a large
    /// payload; instead of aborting the run, re-prompt for properly escaped
    /// JSON. Mirrors `empty_final_retries`.
    pub(crate) malformed_tool_arg_retries: u8,
    /// Mid-stream decode-failure recovery budget: one bounded re-send for
    /// the "bytes arrived but were garbage" transport class, whose errors
    /// never reach the provider ladder (that wraps only the stream open).
    pub(crate) stream_decode_retries: u8,
    /// Run-wide budget of continuations with retained output-guard notes.
    pub(crate) output_guard_retries: u8,
    /// Truncation pressure: how many tool results this run truncated at the
    /// effective cap, and whether the output-size-lever hint has fired.
    /// Repeated truncation is the operator's signal, not just the model's.
    pub(crate) truncated_tool_results: usize,
    pub(crate) truncation_hint_fired: bool,
    /// Tools whose full prose contract has already been delivered this run
    /// (PC-11 Tier B): the wire schema carries only the one-line summary, so
    /// the first result of each tool rides the deferred-footer channel with
    /// the complete text — once, hereafter tracked here.
    pub(crate) briefed_tools: std::collections::HashSet<String>,
    /// Repeated-tool-failure tripwire. When an equivalent failing action
    /// repeats — same fingerprint AND repeated failure output — inject a
    /// corrective nudge so the model re-reads the target, follows the
    /// recovery hint, adjusts, or gives up. A compile-fix loop failing with
    /// a fresh error each rebuild is progress, not thrash.
    pub(crate) repeated_tool_failure_nudges: u8,
    /// Fingerprint of the most recent failing call; a match against it
    /// means the model repeated the call unchanged.
    pub(crate) last_failed_call: Option<(String, u64)>,
    /// Bounded ring of recent failing calls, each paired with its
    /// process-output digest so a near-identical retry only counts as a
    /// repeat when the failure output repeated too.
    pub(crate) recent_failed_calls: std::collections::VecDeque<(ToolCall, Option<u64>)>,
    /// Failure-CLASS stall guard: how often each `(tool class, first error
    /// line)` signature has failed this run, and which signatures already
    /// earned their nudge. Separate from `recent_failed_calls` on purpose: that
    /// ring keys on the call's own fingerprint, so a model retrying one wall
    /// with new flags every turn (`git show`, `git status`, `git log`) never
    /// collides with it.
    pub(crate) failure_signatures: std::collections::HashMap<(String, String), u8>,
    pub(crate) nudged_failure_signatures: std::collections::HashSet<(String, String)>,
    /// Repeated-tool-SUCCESS tripwire, mirror of the failure one: a model
    /// stuck re-issuing the same succeeding call verbatim (re-reading the
    /// same file lines because it can't decide what to do next) burns the
    /// budget on no-op reads the failure tripwire never sees. Same nudge
    /// cap so it can't dominate the turn budget.
    pub(crate) repeated_tool_success_nudges: u8,
    pub(crate) last_successful_call: Option<(String, u64)>,
    /// The inspection-thrash guard: its counters, transitions, and the
    /// arithmetic that decides when it escalates live on [`InspectionGuard`].
    pub(crate) inspection: InspectionGuard,
    /// Host-environment probe guard: read-only calls aimed outside the
    /// workspace into host state (`~/.cargo`, `printenv`, `which`). Its own
    /// budget beside the inspection guard — the two catch different shapes.
    #[serde(default)]
    pub(crate) host_probe: HostProbeGuard,
    /// One-shot per tier: once the model has been told it's running low on
    /// context, don't re-nudge every iteration (that wastes tokens).
    /// Escalates from a wind-down hint to a stop-now demand if pressure
    /// crosses the higher bar on a later iteration.
    pub(crate) pressure_nudge_tier: Option<PressureNudgeTier>,
    /// Request-size regression watch: consecutive provider-reported prompt
    /// totals. A material drop between consecutive requests means the
    /// request surface shed content without the loop appending less — the
    /// shape that makes a cache-hit-rate drop unattributable.
    pub(crate) previous_prompt_tokens: Option<usize>,
    pub(crate) last_request_shrunk_iteration: Option<usize>,
    /// One-shot proactive planning nudge: fired on iteration 0 when the
    /// session had an objective but no todo list yet, so the plan is
    /// recorded before the context fills up.
    pub(crate) planning_nudge_emitted: bool,
    /// Set at the first progress-making workspace call; the completion gate
    /// and the tool-required hold both read it.
    pub(crate) tool_action_started: bool,
    /// Completion gate: before accepting a no-tool-call response as the
    /// final answer, one chance to finish or reconcile an open todo list.
    /// Bounded — the gate adds a checkpoint, never a hard block.
    pub(crate) completion_gate_nudges: u8,
    /// Charge time, not completions: fast siblings must not exhaust the wait.
    pub(crate) background_wait_spent: std::time::Duration,
    pub(crate) background_abandoned: bool,
    /// Tool-required hold: fires at most once when the send expected
    /// workspace action and the model answered prose-only.
    pub(crate) tool_required_hold_fired: bool,
    /// Plan-approval gate: fires at most once per run — the first
    /// no-tool-call answer while plan mode is active is the proposed plan;
    /// after approval (or denial) a later prose answer is a genuine final
    /// response, not another plan to approve.
    pub(crate) plan_gate_fired: bool,
    /// Verification nudge: fires at most once per run; after it the next
    /// final answer is honored (a checkpoint, not a block).
    pub(crate) verification_nudge_fired: bool,
    /// Degenerate-reasoning watch fires at most once per run — the
    /// operator needs one early warning, not a timeline of the collapse.
    pub(crate) degenerate_reasoning_emitted: bool,
    /// Narration nudge: fires at most once per run; after it the next
    /// final answer is honored.
    pub(crate) narration_nudge_fired: bool,
    /// Leaked-markup nudge fires at most once per run; a second
    /// markup-only turn fails the run instead of completing silently.
    pub(crate) leaked_markup_nudge_fired: bool,
    /// Post-approval execution nudge: armed when a plan is approved
    /// mid-run, disarmed by any post-approval tool call (once execution
    /// begins, a later prose final is a legitimate completion the other
    /// hold families judge), and fires at most once.
    pub(crate) post_approval_nudge_armed: bool,
    pub(crate) post_approval_nudge_fired: bool,
    pub(crate) post_approval_tool_work: bool,
    /// Exhausted-context fallback fires at most once per run, on the
    /// no-tool-call final-answer path when the accumulated context has
    /// reached the compaction budget — the model must answer now (or
    /// record remaining steps) rather than complete into a context that
    /// cannot grow further.
    pub(crate) exhausted_fallback_emitted: bool,
    /// Overflow-recovery budget: forced deterministic compactions after the
    /// provider rejected a request as exceeding its real context window.
    /// Bounded so a pathological window can't loop forever; after the cap
    /// the overflow error surfaces as a normal `LlmError`.
    pub(crate) overflow_recoveries: usize,
    /// How many times this run dropped inline media after the endpoint
    /// refused a part's content type (`content.type is invalid`, GLM 1210).
    /// One retry is the whole ladder: a profile that refuses media keeps
    /// refusing it, so the second refusal surfaces as the run's error.
    pub(crate) media_refusals: usize,
    /// How many times this run dropped inline audio after the endpoint
    /// rejected the `input_audio` variant. Kept separate from image refusals
    /// so disabling audio never removes a supported image, and checked before
    /// re-sending a `listen_audio` clip after recovery.
    pub(crate) audio_refusals: usize,
    /// Trusted-tier advisory ladders: chains of consecutive identical
    /// succeeding/failing calls (see [`AdvisoryLadder`]).
    pub(crate) advisory_success: AdvisoryLadder,
    pub(crate) advisory_failure: AdvisoryLadder,
    /// The user-message count the ladders have seen; a claimed user turn
    /// (mid-run steering) resets both chains.
    pub(crate) advisory_seen_user_turns: Option<usize>,
    /// Mutation calls whose result carried an error this run, oldest first,
    /// capped FIFO ([`MAX_RECORDED_FAILED_MUTATIONS`]). The re-issue watch
    /// compares each iteration's failing mutations against this set: a
    /// fingerprint already present means the model re-issued a mutation
    /// that failed before — exactly the "did the earlier attempt actually
    /// apply?" moment the reminder exists for.
    pub(crate) failed_mutations: Vec<(String, u64)>,
    /// The subset of `failed_mutations` the re-issue watch has already
    /// reminded about — one reminder per fingerprint, ever; after that the
    /// iteration cap is the backstop.
    pub(crate) mutation_reissue_reminded: Vec<(String, u64)>,
    /// Mid-run auto-compactions this run has already performed at the
    /// iteration boundary (the projected total crossed the effective window).
    /// Bounded so a run whose retained window alone overflows the model
    /// cannot compact every iteration; past the cap the provider's overflow
    /// error surfaces (and its own recovery ladder is separately bounded).
    /// `serde(default)`: runs serialized before this field existed keep
    /// loading with a zero count.
    #[serde(default)]
    pub(crate) midrun_compactions: usize,
    /// Mid-run FORCED compactions: the deterministic tier at
    /// `budget × compaction_force_ratio` (default 90%), which compacts
    /// without waiting for the model to react to the wrap-up nudges. Bounded
    /// separately from `midrun_compactions` (the effective-window wall guard)
    /// so a long-horizon run cannot spend the wall guard's attempts early —
    /// the wall tier keeps its own budget for genuine wall crossings.
    /// `serde(default)`: runs serialized before this field existed keep
    /// loading with a zero count.
    #[serde(default)]
    pub(crate) forced_compactions: usize,
    /// Consecutive failed compaction attempts — a failed cut or a failed
    /// post-compaction rebuild, either tier sharing the one counter. Past
    /// the bound the boundary stops attempting: each retry would pay the
    /// same failing surface again, and the run proceeding on the
    /// un-compacted prompt lets the provider's overflow error and its
    /// recovery ladder act as the honest backstop. Any successful
    /// compaction clears it. `serde(default)`: runs serialized before this
    /// field existed keep loading with a zero streak.
    #[serde(default)]
    pub(crate) compaction_failure_streak: usize,
}

/// Bound on the failed-mutation fingerprint memory. A long run can fail many
/// distinct mutations; past the cap the oldest entries fall off and the
/// generic thrash machinery (ladders, repeated-failure nudges) still covers
/// the repeats.
pub(crate) const MAX_RECORDED_FAILED_MUTATIONS: usize = 32;

/// How many distinct failure-CLASS signatures the stall guard tracks. Bounded
/// so a run spewing dozens of unrelated errors cannot grow the guard without
/// limit; past the cap a new class simply goes unguarded (the run is already
/// being told plenty).
pub(crate) const MAX_RECORDED_FAILURE_SIGNATURES: usize = 12;

/// Consecutive failed compaction attempts (cut or rebuild, either tier
/// sharing the counter) before the boundary stops attempting. Parity: ZCode
/// ships the same idea as `MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES = 3`
/// (`compact/policy.ts`) — a compaction that failed three times in a row
/// will fail the fourth the same way, and the retries are not free.
pub(crate) const MAX_CONSECUTIVE_COMPACTION_FAILURES: usize = 3;

impl HoldState {
    /// Record one failure-CLASS signature and return its running count — the
    /// input the stall guard compares against its threshold.
    ///
    /// The map is bounded: once it holds [`MAX_RECORDED_FAILURE_SIGNATURES`]
    /// distinct classes, an unseen class gets no count (and so no nudge)
    /// instead of evicting the signature that is stalling right now. A run
    /// with that many distinct failure classes is already reporting plenty.
    pub(crate) fn note_failure_signature(&mut self, signature: &(String, String)) -> u8 {
        if let Some(count) = self.failure_signatures.get_mut(signature) {
            *count = count.saturating_add(1);
            return *count;
        }
        if self.failure_signatures.len() >= MAX_RECORDED_FAILURE_SIGNATURES {
            return 0;
        }
        self.failure_signatures.insert(signature.clone(), 1);
        1
    }

    /// Fold this iteration's failure signatures and return the first class that
    /// has now crossed the stall threshold and not yet earned its nudge.
    ///
    /// The crossing is claimed here — the signature is marked nudged — so one
    /// stall earns exactly one nudge, not one per iteration. Callers render the
    /// nudge; this decides.
    pub(crate) fn failure_signature_crossing(
        &mut self,
        signatures: &[(String, String)],
        threshold: u8,
    ) -> Option<((String, String), u8)> {
        for signature in signatures {
            let repeats = self.note_failure_signature(signature);
            if repeats >= threshold && !self.nudged_failure_signatures.contains(signature) {
                self.nudged_failure_signatures.insert(signature.clone());
                return Some((signature.clone(), repeats));
            }
        }
        None
    }

    /// Start the class-stall count over because the run changed the workspace.
    ///
    /// Counts that only ever climb cannot tell a wall from a fix-and-rerun
    /// loop: a long run alternating an edit with the same failing test line
    /// would collect six across hours of real progress and be told to stop.
    /// A successful progress-making call is the evidence that the loop is
    /// moving, so the tally starts fresh; the already-nudged set is kept, since
    /// one class earns at most one nudge per run.
    pub(crate) fn reset_failure_signatures(&mut self) {
        self.failure_signatures.clear();
    }

    /// Record one failing mutation fingerprint, FIFO-capped. Returns whether
    /// the fingerprint was already recorded before this call (i.e. this is a
    /// re-issue of an earlier failed mutation).
    pub(crate) fn note_failed_mutation(&mut self, fingerprint: (String, u64)) -> bool {
        let reissue = self.failed_mutations.contains(&fingerprint);
        if !reissue {
            self.failed_mutations.push(fingerprint);
            if self.failed_mutations.len() > MAX_RECORDED_FAILED_MUTATIONS {
                self.failed_mutations.remove(0);
            }
        }
        reissue
    }

    /// Whether this failed-mutation fingerprint has already been reminded
    /// about; marks it reminded when not.
    pub(crate) fn claim_mutation_reissue_reminder(&mut self, fingerprint: &(String, u64)) -> bool {
        if self.mutation_reissue_reminded.contains(fingerprint) {
            return false;
        }
        self.mutation_reissue_reminded.push(fingerprint.clone());
        true
    }

    /// Whether the boundary may attempt a compaction this iteration: the
    /// consecutive-failure streak (either tier shares the counter) must sit
    /// under the bound.
    pub(crate) fn compaction_attempt_allowed(&self) -> bool {
        self.compaction_failure_streak < MAX_CONSECUTIVE_COMPACTION_FAILURES
    }

    /// Record one failed compaction attempt (a failed cut or a failed
    /// post-compaction rebuild — both mean the run continues on the
    /// un-compacted prompt). Returns whether the streak JUST reached the
    /// bound, so the boundary emits the visible stalled event exactly once
    /// instead of every boundary after.
    pub(crate) fn note_compaction_failure(&mut self) -> bool {
        self.compaction_failure_streak += 1;
        self.compaction_failure_streak == MAX_CONSECUTIVE_COMPACTION_FAILURES
    }

    /// A compaction fully landed (cut + rebuild both succeeded): the streak
    /// clears and the boundary may attempt again.
    pub(crate) fn note_compaction_success(&mut self) {
        self.compaction_failure_streak = 0;
    }
}

/// Nudge budget the inspection guard's counter climbs to and its
/// blocked-transition saturates to.
pub(crate) const MAX_INSPECTION_NUDGES: u8 = 2;

/// The inspection-thrash guard: one state machine for "the model keeps
/// reading instead of acting". It owns every counter the guard reads, the
/// transitions that move them, and the arithmetic that decides when it
/// escalates.
///
/// Two failure shapes shaped it. A flash model burned 76 reads and the whole
/// iteration budget on re-reads laundered by one fresh needle per turn — so
/// repeats are counted per call (`repeat_calls` accumulates across turns;
/// only real workspace progress clears it), never per turn. A UI-audit
/// session armed a 30 s grace mid-audit and the nudge fired twice 4 s apart
/// — so read-only research runs arm at the audit
/// grace floor (`INSPECTION_AUDIT_GRACE_FLOOR_SECONDS`, weighed by
/// `inspection_grace_armed`) and the nudge waits out `max(grace, floor)`
/// while no workspace progress has landed.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct InspectionGuard {
    /// Turns that produced no new inspection evidence. The nudge counter
    /// only counts turns with no new evidence, so healthy discovery can
    /// explore a real repo without weakening the guard.
    pub(crate) only_turns: usize,
    pub(crate) no_progress_streak: usize,
    /// Fingerprints of evidence already presented; a re-presented
    /// fingerprint is a repeat, not discovery.
    pub(crate) fingerprints: std::collections::HashSet<(String, u64)>,
    /// Cumulative count of inspection calls that re-presented already-seen
    /// evidence without workspace progress in between — per-call, so a
    /// drifting model cannot launder a turn of re-reads by mixing in one
    /// fresh needle.
    pub(crate) repeat_calls: usize,
    pub(crate) nudge_count: u8,
    /// The action phase: after repeated unproductive investigation
    /// (configured caps or the no-progress streak), read-only tools come
    /// off the non-frozen wire surface, inspection-only call batches are
    /// rejected at execute time, and one blocked-inspection nudge is
    /// injected. A progress-making call (completed or failed) ends the
    /// phase.
    pub(crate) action_phase_active: bool,
    /// One-shot: the action-phase entry nudge fires once per activation.
    pub(crate) action_phase_nudge_emitted: bool,
    /// First progress-making call (completed OR failed — the same pair
    /// that resets the guard): the audit floor lifts once this lands.
    #[serde(skip)]
    pub(crate) first_workspace_progress_at: Option<std::time::Instant>,
}

impl InspectionGuard {
    /// Whether the guard's configured budget is spent — the configured
    /// turn cap, the no-progress streak reaching the nudge threshold
    /// scaled by the full nudge budget, or the cumulative repeat counter
    /// reaching its own exhaustion multiple (`repeat_after × nudges × 4`).
    /// The repeat exhaustion exists because a thousand-small-calls run can
    /// keep every turn's streak at zero with fresh evidence while
    /// re-presenting hundreds of already-seen rows — the exact shape the
    /// per-call counter exists to catch.
    pub(crate) fn budget_exhausted(
        &self,
        max_turns: Option<usize>,
        nudge_after: usize,
        repeat_after: usize,
    ) -> bool {
        max_turns.is_some_and(|max_turns| self.only_turns >= max_turns)
            || self.no_progress_streak
                >= nudge_after.saturating_mul(usize::from(MAX_INSPECTION_NUDGES))
            || self.repeat_calls
                >= repeat_after.saturating_mul(usize::from(MAX_INSPECTION_NUDGES).saturating_mul(4))
    }

    /// Evidence count the next nudge waits for: `nudge_after × (count+1)`.
    pub(crate) fn next_nudge_at(&self, nudge_after: usize) -> usize {
        nudge_after.saturating_mul(usize::from(self.nudge_count.saturating_add(1)))
    }

    /// A stale inspection call was rejected in the action phase: keep the
    /// counters exhausted so the next model turn still has the action-only
    /// schema and must edit, test, or report the blocker. A real
    /// mutation/test failure is handled by `action_failed` and explicitly
    /// reopens inspection.
    pub(crate) fn note_blocked(&mut self, nudge_after: usize) {
        self.no_progress_streak = nudge_after.saturating_mul(usize::from(MAX_INSPECTION_NUDGES));
        self.nudge_count = MAX_INSPECTION_NUDGES;
    }

    /// Workspace progress landed (a completed or failed progress-making
    /// call, or a non-inspection turn): the guard reopens entirely. A
    /// legitimate read → edit → re-read verify loop never accumulates
    /// repeats across the edit, and re-reading after a failed action is
    /// legitimate recovery, not thrash.
    pub(crate) fn note_progress(&mut self) {
        self.only_turns = 0;
        self.no_progress_streak = 0;
        self.fingerprints.clear();
        self.repeat_calls = 0;
    }

    /// The first progress-making transition: the action phase ends, its
    /// entry nudge re-arms for a future activation, and the audit floor
    /// lifts.
    pub(crate) fn note_action_phase_transition(&mut self) {
        self.first_workspace_progress_at
            .get_or_insert(std::time::Instant::now());
        self.action_phase_active = false;
        self.action_phase_nudge_emitted = false;
        self.nudge_count = 0;
    }

    /// An inspection-only turn with no workspace progress: the turn and
    /// its re-presented calls accumulate. Fresh evidence resets the
    /// per-turn streak but NOT the per-call repeat count — a fresh needle
    /// each turn is exactly the laundering shape the per-call counter
    /// exists to catch.
    pub(crate) fn note_inspection_turn(&mut self, fresh_evidence: bool, repeated_calls: usize) {
        self.only_turns = self.only_turns.saturating_add(1);
        self.repeat_calls += repeated_calls;
        if fresh_evidence {
            self.no_progress_streak = 0;
        } else {
            // Count an inspection attempt when it repeats known evidence or
            // fails (for example, an invalid line range). A weak model
            // cannot reset this guard by making a succession of slightly
            // wrong calls.
            self.no_progress_streak = self.no_progress_streak.saturating_add(1);
        }
    }

    /// Spend one nudge from the budget; `true` when that nudge was the
    /// final one the budget allows.
    pub(crate) fn note_nudged(&mut self) -> bool {
        let is_final_nudge = self.nudge_count + 1 == MAX_INSPECTION_NUDGES;
        self.nudge_count += 1;
        is_final_nudge
    }

    pub(crate) fn nudge_budget_left(&self) -> bool {
        self.nudge_count < MAX_INSPECTION_NUDGES
    }
}

#[cfg(test)]
mod gate_registry_tests {
    use super::*;

    /// Every file whose emissions the registry must account for. holds.rs
    /// is deliberately absent — it contains the registry itself, and
    /// scanning it would make the live-emission test self-satisfying.
    const RUNNER_SOURCES: &[&str] = &[
        include_str!("../runner.rs"),
        include_str!("context.rs"),
        include_str!("entrypoints.rs"),
        include_str!("final_gates.rs"),
        include_str!("phases.rs"),
        include_str!("prompt_prep.rs"),
        include_str!("prompts.rs"),
        include_str!("run_ledger.rs"),
        include_str!("session_context.rs"),
        include_str!("support.rs"),
        include_str!("tool_exec.rs"),
        include_str!("tests.rs"),
    ];

    /// `oxloop.*` event-name literals on code lines (comment lines skipped
    /// so prose references don't read as emissions).
    fn emitted_oxloop_events(source: &str) -> Vec<&str> {
        let mut events = Vec::new();
        for line in source.lines() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let mut rest = line;
            while let Some(offset) = rest.find("\"oxloop.") {
                let after_quote = &rest[offset + 1..];
                let end = after_quote
                    .find('"')
                    .expect("unterminated oxloop event literal");
                events.push(&after_quote[..end]);
                rest = &after_quote[end + 1..];
            }
        }
        events
    }

    #[test]
    fn every_nudge_emission_is_a_registered_gate() {
        for source in RUNNER_SOURCES {
            for event in emitted_oxloop_events(source) {
                if event.ends_with("nudge") {
                    assert!(
                        HOLD_GATES.iter().any(|gate| gate.event == event),
                        "`{event}` is emitted by the runner but no HOLD_GATES \
                         row declares it — register the gate with a tier so \
                         the posture dial governs it"
                    );
                }
            }
        }
    }

    #[test]
    fn every_registered_event_has_a_live_emission_site() {
        for gate in HOLD_GATES {
            if gate.event.is_empty() {
                continue;
            }
            let literal = format!("\"{}\"", gate.event);
            assert!(
                RUNNER_SOURCES
                    .iter()
                    .any(|source| source.contains(literal.as_str())),
                "HOLD_GATES row `{}` names `{}` but no runner module emits it",
                gate.id,
                gate.event
            );
        }
    }

    #[test]
    fn every_registered_event_is_documented() {
        // A nudge's identity is its witnessing event, and the runtime
        // contracts are the one document that must name the family: a
        // registry row whose event no docs line mentions is a model-facing
        // directive the operator cannot look up. The prompt-constant guard
        // (`prompts::advisory_repeat_detailed_tests`) covers the constants;
        // this covers the registry-delivered hints it cannot see.
        const DOC: &str = include_str!("../../../../docs/runtime-contracts.md");
        for gate in HOLD_GATES {
            if gate.event.is_empty() {
                continue;
            }
            assert!(
                DOC.contains(gate.event),
                "HOLD_GATES row `{}` names `{}` but docs/runtime-contracts.md \
                 never mentions the event — document the nudge beside its \
                 contract",
                gate.id,
                gate.event
            );
        }
    }

    #[test]
    fn registry_rows_have_unique_ids() {
        let mut ids: Vec<&str> = HOLD_GATES.iter().map(|gate| gate.id).collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "HOLD_GATES ids must be unique");
    }

    #[test]
    fn hold_state_round_trips_through_serialization() {
        let holds = HoldState {
            tool_required_hold_fired: true,
            completion_gate_nudges: 1,
            pressure_nudge_tier: Some(PressureNudgeTier::Warn),
            last_successful_call: Some(("read".to_string(), 7)),
            ..HoldState::default()
        };
        let json = serde_json::to_string(&holds).expect("serialize HoldState");
        let parsed: HoldState = serde_json::from_str(&json).expect("deserialize HoldState");
        assert!(parsed.tool_required_hold_fired);
        assert_eq!(parsed.completion_gate_nudges, 1);
        assert_eq!(parsed.pressure_nudge_tier, Some(PressureNudgeTier::Warn));
        assert_eq!(parsed.last_successful_call, Some(("read".to_string(), 7)));
        assert!(
            parsed.inspection.first_workspace_progress_at.is_none(),
            "the clock anchor stays in-loop and never rides the wire"
        );
    }
}

#[cfg(test)]
mod inspection_guard_tests {
    use super::*;

    /// A turn-by-turn timeline through the guard, pinning the two
    /// contracts: re-reads cannot be laundered by a fresh needle (per-call
    /// repeat counting), and the nudge ladder spends its budget one at a
    /// time before the blocked transition saturates the counters.
    #[test]
    fn inspection_guard_timeline_matches_the_incident_contract() {
        let nudge_after = 3usize;
        let mut guard = InspectionGuard::default();

        // A drifting model re-reads with one fresh needle per turn.
        guard.note_inspection_turn(true, 1);
        assert_eq!(guard.only_turns, 1);
        assert_eq!(
            guard.repeat_calls, 1,
            "a fresh needle does not launder the re-presented call"
        );
        assert_eq!(
            guard.no_progress_streak, 0,
            "fresh evidence resets the per-turn streak"
        );
        guard.note_inspection_turn(false, 3);
        assert_eq!(guard.only_turns, 2);
        assert_eq!(guard.repeat_calls, 4);
        assert_eq!(guard.no_progress_streak, 1);

        // The streak must reach nudge_after × the full nudge budget (3 × 2)
        // before the guard's budget is exhausted.
        for _ in 0..3 {
            assert!(!guard.budget_exhausted(None, nudge_after, 40));
            guard.note_inspection_turn(false, 0);
        }
        assert_eq!(guard.no_progress_streak, 4);
        assert!(!guard.budget_exhausted(None, nudge_after, 40));
        guard.note_inspection_turn(false, 0);
        guard.note_inspection_turn(false, 0);
        assert_eq!(guard.no_progress_streak, 6);
        assert!(guard.budget_exhausted(None, nudge_after, 40));

        // The nudge ladder spends its budget one at a time; the escalation
        // threshold moves with each spent nudge (3 → 6 → 9).
        assert!(guard.nudge_budget_left());
        assert_eq!(guard.next_nudge_at(nudge_after), 3);
        assert!(!guard.note_nudged());
        assert!(guard.nudge_budget_left());
        assert_eq!(guard.next_nudge_at(nudge_after), 6);
        assert!(guard.note_nudged(), "the second nudge is the final one");
        assert!(!guard.nudge_budget_left());

        // Workspace progress reopens the guard entirely.
        guard.note_progress();
        assert_eq!(guard.only_turns, 0);
        assert_eq!(guard.repeat_calls, 0);
        assert_eq!(guard.no_progress_streak, 0);
        assert!(!guard.budget_exhausted(None, nudge_after, 40));

        // The configured turn cap exhausts the budget by count alone.
        let mut guard = InspectionGuard::default();
        for _ in 0..12 {
            guard.note_inspection_turn(true, 0);
        }
        assert!(guard.budget_exhausted(Some(12), nudge_after, 40));
        assert!(!guard.budget_exhausted(Some(13), nudge_after, 40));
        // The repeat counter exhausts on its own multiple — 40 × 2 × 4 = 320
        // re-presented calls park the guard even with every turn landing a
        // fresh needle (the streak stays 0).
        guard.repeat_calls = 320;
        assert!(guard.budget_exhausted(None, nudge_after, 40));

        // A blocked stale call saturates the counters without a nudge.
        guard.note_blocked(nudge_after);
        assert!(!guard.nudge_budget_left());
        assert!(guard.budget_exhausted(None, nudge_after, 40));

        // The first progress transition ends the action phase and lifts
        // the audit floor.
        guard.note_action_phase_transition();
        assert!(guard.first_workspace_progress_at.is_some());
        assert!(!guard.action_phase_active);
        assert!(!guard.action_phase_nudge_emitted);
        assert_eq!(guard.nudge_count, 0);
    }
}

#[cfg(test)]
mod failure_signature_tests {
    use super::*;

    fn signature(class: &str, line: &str) -> (String, String) {
        (class.to_string(), line.to_string())
    }

    #[test]
    fn counts_per_class_and_keeps_the_tracked_one_past_the_cap() {
        // The stall guard counts one failure CLASS, so the same wall retried
        // with new flags keeps climbing the same counter.
        let mut holds = HoldState::default();
        let git = signature("process_exec git", "fatal: not a git repository");
        assert_eq!(holds.note_failure_signature(&git), 1);
        assert_eq!(holds.note_failure_signature(&git), 2);
        assert_eq!(holds.note_failure_signature(&git), 3);

        for index in 0..MAX_RECORDED_FAILURE_SIGNATURES {
            holds.note_failure_signature(&signature(&format!("tool{index}"), "boom"));
        }
        // Past the cap an unseen class gets no count rather than evicting the
        // stall that is happening right now.
        assert_eq!(holds.note_failure_signature(&signature("late", "boom")), 0);
        assert_eq!(
            holds.note_failure_signature(&git),
            4,
            "the tracked class keeps counting"
        );
    }

    #[test]
    fn one_wall_retried_with_different_flags_crosses_once() {
        // The live failure this guards: one wall retried as `git show`,
        // `git status`, `git log`, `rev-parse`, `git -c …`, `git --git-dir …`.
        // Different argv, same failure line — one stall, one nudge, on the
        // crossing. The argv never reaches the signature.
        let error = (
            "process_exec git".to_string(),
            "fatal: not a git repository: (null)".to_string(),
        );
        let mut holds = HoldState::default();
        assert_eq!(
            holds.failure_signature_crossing(std::slice::from_ref(&error), 3),
            None
        );
        assert_eq!(
            holds.failure_signature_crossing(std::slice::from_ref(&error), 3),
            None
        );
        let (signature, repeats) = holds
            .failure_signature_crossing(std::slice::from_ref(&error), 3)
            .expect("the third failure of one class crosses");
        assert_eq!(signature, error);
        assert_eq!(repeats, 3);
        // The crossing is claimed: a later repeat of the same class (even a
        // batch of two in one iteration) does not nudge again.
        assert_eq!(
            holds.failure_signature_crossing(&[error.clone(), error.clone()], 3),
            None
        );

        // A fix loop whose error keeps CHANGING is a new class each time and
        // never crosses — new error text is progress, not a stall.
        let mut changing = HoldState::default();
        for line in [
            "error: pathspec 'a'",
            "error: pathspec 'b'",
            "error: pathspec 'c'",
        ] {
            let signature = ("process_exec git".to_string(), line.to_string());
            assert_eq!(changing.failure_signature_crossing(&[signature], 3), None);
        }

        // A second, unrelated class crosses on its own count.
        let mut two_walls = HoldState::default();
        let read = ("read".to_string(), "no such file".to_string());
        assert_eq!(
            two_walls.failure_signature_crossing(&[error.clone(), error], 3),
            None
        );
        assert_eq!(
            two_walls.failure_signature_crossing(&[read.clone(), read.clone()], 3),
            None
        );
        assert!(
            two_walls.failure_signature_crossing(&[read], 3).is_some(),
            "the second class crosses on its own third failure"
        );
    }

    #[test]
    fn progress_starts_the_class_tally_over() {
        // A long run alternating an edit with the same failing test line is a
        // fix-and-rerun loop, not a wall: the count belongs to the current
        // stretch, so a successful progress-making call clears it.
        let mut holds = HoldState::default();
        let wall = (
            "process_exec cargo".to_string(),
            "error: could not compile `agent`".to_string(),
        );
        for _ in 0..5 {
            assert_eq!(
                holds.failure_signature_crossing(std::slice::from_ref(&wall), 6),
                None
            );
            holds.reset_failure_signatures();
        }
        // Six failures with no progress between them still cross.
        for _ in 0..5 {
            assert_eq!(
                holds.failure_signature_crossing(std::slice::from_ref(&wall), 6),
                None
            );
        }
        assert!(
            holds
                .failure_signature_crossing(std::slice::from_ref(&wall), 6)
                .is_some(),
            "six consecutive failures of one class still cross"
        );
        // The tally reset keeps the already-nudged set: one nudge per class.
        holds.reset_failure_signatures();
        for _ in 0..6 {
            holds.failure_signature_crossing(std::slice::from_ref(&wall), 6);
        }
        assert!(
            holds
                .failure_signature_crossing(std::slice::from_ref(&wall), 6)
                .is_none(),
            "a class earns one nudge per run, however often it re-stalls"
        );
    }
}

#[cfg(test)]
mod advisory_ladder_tests {
    use super::*;

    fn read_fp() -> (String, u64) {
        ("read:units.js".to_string(), 7)
    }

    /// A4.2: exactly three reminders over a long identical-call chain —
    /// at 3 (gentle), 5, and 8 — and no cap ever stops the chain.
    #[test]
    fn ladder_fires_exactly_at_three_five_eight() {
        let mut ladder = AdvisoryLadder::default();
        let mut crossings = Vec::new();
        for _ in 0..100 {
            if let Some((count, crossed)) = ladder.advance(&[read_fp()]) {
                assert_eq!(
                    crossed,
                    read_fp(),
                    "the crossing names the call the advisory is about"
                );
                crossings.push(count);
            }
        }
        assert_eq!(crossings, vec![3, 5, 8]);
        assert_eq!(ladder.count(), 100, "no per-run cap on the chain itself");
    }

    /// A different call resets the chain; one turn's multiple identical
    /// calls count per call.
    #[test]
    fn ladder_resets_on_a_different_call_and_counts_per_call() {
        let mut ladder = AdvisoryLadder::default();
        assert_eq!(
            ladder.advance(&[read_fp(), read_fp(), read_fp()]),
            Some((3, read_fp()))
        );
        assert_eq!(ladder.count(), 3);
        assert_eq!(
            ladder.advance(&[("grep:needle".to_string(), 1)]),
            None,
            "a different fingerprint starts over"
        );
        assert_eq!(ladder.count(), 1);
        assert_eq!(
            ladder.advance(&[read_fp()]),
            None,
            "switching back is a fresh chain too"
        );
        assert_eq!(ladder.count(), 1);
        ladder.reset();
        assert_eq!(ladder.count(), 0);
        assert!(ladder.advance(&[read_fp()]).is_none());
    }

    /// Bookkeeping transparency rides the collection site (only
    /// non-transparent fingerprints reach `advance`), so a mixed turn of
    /// transparent bookkeeping never even enters the chain here.
    #[test]
    fn ladder_only_receives_collectible_fingerprints() {
        let mut ladder = AdvisoryLadder::default();
        assert!(
            ladder.advance(&[]).is_none(),
            "an empty turn advances nothing"
        );
        assert_eq!(ladder.count(), 0);
    }
}
