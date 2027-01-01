//! Routing cluster of `AgentPool`: execution-policy lookup, execution-target
//! resolution, and the adaptive small/big-Brain routing scorer (verbatim move
//! from `fleet.rs`; parent-called privates become pub(super) — the same
//! fleet-subtree audience they had as parent privates).

use super::*;

/// The dispatch chain for one send. An autonomous session's stored roster
/// replaces the selected profile's configured `fallback_providers` chain;
/// attended sessions — and an autonomous session without a roster — use the
/// configured chain.
fn failover_chain(autonomous: bool, roster: Option<&[String]>, fallback: &[String]) -> Vec<String> {
    if autonomous {
        roster.unwrap_or(fallback).to_vec()
    } else {
        fallback.to_vec()
    }
}

/// Breaker-ordered dispatch ladder. Attended sends keep the selected agent
/// first — an explicit pick outranks health bookkeeping — and only the chain
/// reorders; autonomous sends let a tripped primary move to the back, since
/// enabling the mode accepts the prompt-cache re-bill a provider switch
/// costs.
/// Whether a send carries an explicit operator pick (route_mode `manual`): the
/// one case where health bookkeeping may not reorder the head of the ladder.
fn is_manual_pin(requested: Option<&str>) -> bool {
    requested
        .map(str::trim)
        .is_some_and(|name| !name.is_empty() && name != AUTO_AGENT_ID)
}
/// Whether a fallback-chain candidate may serve a turn. An image turn must not
/// fail over onto a profile that cannot accept images — the provider 404s or
/// silently drops the attachment and the run dies on a fixable mis-route.
/// Text turns admit every candidate.
fn chain_entry_allowed(has_images: bool, profile_vision: bool) -> bool {
    !has_images || profile_vision
}

fn order_ladder(
    names: &[String],
    autonomous: bool,
    breaker: &shared::failover::FailoverBreaker,
) -> (Vec<String>, Vec<String>) {
    if !autonomous {
        // An explicit pick outranks health bookkeeping — and last-known-good
        // recall: only the chain reorders, so the promotion applies there.
        let (tail, tail_demoted) = breaker.order(&names[1..]);
        let (tail, _) = breaker.promote_recent_success(&tail);
        let mut ordered = vec![names[0].clone()];
        ordered.extend(tail);
        (ordered, tail_demoted)
    } else {
        // Autonomous mode accepts the prompt-cache re-bill a switch costs, so
        // health may order the whole ladder. Recall may not displace the pick:
        // `last_success` is process-wide, so a dispatch in any other session
        // would otherwise hand this session's turns to that other profile
        // while the pinned one is perfectly healthy. Recall reorders the chain
        // below the pin, and reaches the whole ladder only once health has
        // already demoted the pin.
        let (ordered, demoted) = breaker.order(names);
        let recall_from = if ordered.first() == names.first() {
            1
        } else {
            0
        };
        let split = recall_from.min(ordered.len());
        let (tail, _) = breaker.promote_recent_success(&ordered[split..]);
        let mut ordered = ordered;
        ordered.truncate(split);
        ordered.extend(tail);
        (ordered, demoted)
    }
}

/// The ladder's terminal error. The wording is load-bearing: the swarm
/// orchestrator's `outcome_is_rate_limited` classifies a failed child by
/// matching this shape, so a re-worded wrapper silently demotes a rate-limited
/// child to a generic failure.
pub(super) fn ladder_exhausted(last_error: &Option<(String, Error)>) -> Error {
    match last_error {
        Some((agent, error)) => Error::Agent(format!(
            "All configured providers failed; last failure from '{}': {}",
            agent, error
        )),
        None => Error::Agent("No agent candidates available".to_string()),
    }
}

impl AgentPool {
    /// Return the operator's configured execution policies for a managed
    /// specialist. Swarm children use these same policies in their isolated
    /// worktree; approval mode may be unattended, but it never expands them.
    pub fn execution_policies(&self, specialist: &str) -> Result<(CommandPolicy, NetworkPolicy)> {
        let managed = self.managed(specialist)?;
        Ok((
            managed.runtime_config.security.command_policy.clone(),
            managed.runtime_config.security.network_policy,
        ))
    }

    pub(super) async fn execution_target(
        &self,
        requested: Option<&str>,
    ) -> Result<ExecutionTarget> {
        let selected = self.resolve_name(requested)?;
        let managed = self.managed(
            selected
                .as_deref()
                .ok_or_else(|| Error::Agent("No agent selected".to_string()))?,
        )?;
        managed.request_count.fetch_add(1, Ordering::Relaxed);
        Ok(ExecutionTarget {
            selected,
            agent: Arc::clone(&managed.agent),
        })
    }

    /// Resolve the dispatch ladder for one send: the selected agent first,
    /// then the session's failover chain. An autonomous session
    /// (`oxagent.autonomous`) with a stored roster (`oxagent.roster`) replaces
    /// the selected profile's configured `fallback_providers` chain with that
    /// roster; unknown names are skipped with a warning so one stale entry
    /// cannot kill an unattended run. The provider-health breaker
    /// (`shared::failover`) then orders the ladder: attended sends keep the
    /// selected agent first (an explicit pick outranks health bookkeeping) and
    /// only the chain is reordered; autonomous sends let a tripped primary
    /// move to the back — enabling the mode accepts that a switch re-bills
    /// the prompt cache on the new provider.
    pub(super) async fn execution_candidates(
        &self,
        session_id: &SessionId,
        requested: Option<&str>,
        message: &str,
        has_images: bool,
    ) -> Result<Vec<(String, ManagedAgent)>> {
        self.execution_candidates_inner(session_id, requested, message, has_images, true)
            .await
    }

    /// Resolve exactly one consult candidate without appending the profile's
    /// configured `fallback_providers` chain. The consult broker owns the
    /// approved Big-Brain roster and its failover walk; following the normal
    /// fleet chain here would expand that roster and misattribute a fallback.
    pub(super) async fn consult_execution_candidate(
        &self,
        session_id: &SessionId,
        requested: Option<&str>,
        message: &str,
    ) -> Result<(String, ManagedAgent)> {
        let candidates = self
            .execution_candidates_inner(session_id, requested, message, false, false)
            .await?;
        candidates
            .into_iter()
            .next()
            .ok_or_else(|| Error::Agent("No agent candidates available".to_string()))
    }

    async fn execution_candidates_inner(
        &self,
        session_id: &SessionId,
        requested: Option<&str>,
        message: &str,
        has_images: bool,
        include_fallback_chain: bool,
    ) -> Result<Vec<(String, ManagedAgent)>> {
        let selected = if self.should_route_adaptively(requested) {
            self.route_agent(message, has_images)?
        } else {
            self.resolve_name(requested)?
                .ok_or_else(|| Error::Agent("No agent selected".to_string()))?
        };
        // An explicit pick outranks health bookkeeping, so `order_ladder`
        // keeps it first — which means a pinned profile the provider has
        // parked (spent quota window, rejected credential) is re-sent into
        // the same dead window on every turn. Refuse it here, before any
        // provider call, and name the reset: a pin stays explicit, and the
        // send costs nothing. An autonomous session keeps failover instead:
        // `order_ladder` demotes the parked pick and the roster answers, so
        // the hard refusal is for attended sends only.
        let meta = self.pinned_memory.get_session_metadata(session_id).await;
        let autonomous = meta.as_ref().is_some_and(shared::types::autonomous_mode);
        if is_manual_pin(requested) && !autonomous {
            if let Some((until, class)) =
                shared::failover::global().park(&selected, chrono::Utc::now())
            {
                return Err(Error::Agent(format!(
                    "profile '{selected}' parked until {} ({}); no request was sent. Resend \
                     after the window closes, or `/model <name>` to pin a profile that is not \
                     parked.",
                    until.format("%H:%M"),
                    class.as_str()
                )));
            }
        }
        let managed = self.managed(&selected)?;
        if !include_fallback_chain {
            return Ok(vec![(selected, managed)]);
        }

        let roster = if autonomous {
            meta.as_ref().and_then(shared::types::session_roster)
        } else {
            None
        };
        let chain = failover_chain(autonomous, roster.as_deref(), &managed.fallback_providers);

        let mut seen = HashSet::from([selected.clone()]);
        let mut candidates = vec![(selected.clone(), managed)];
        for name in &chain {
            if name == &selected || !seen.insert(name.clone()) {
                continue;
            }
            match self.managed(name) {
                Ok(entry) => {
                    // An image-bearing turn must not fail over onto a profile
                    // that cannot accept images: the provider 404s or drops
                    // the attachment and a fixable mis-route kills the run.
                    // The picked agent stays first regardless (an explicit
                    // pick outranks health bookkeeping); only the fallback
                    // chain is vision-filtered.
                    if !chain_entry_allowed(has_images, entry.vision) {
                        tracing::warn!(
                            target: "fleet.failover",
                            session = %session_id,
                            profile = %name,
                            "skipping a non-vision profile in the failover chain of an image turn"
                        );
                        continue;
                    }
                    candidates.push((name.clone(), entry));
                }
                Err(_) if autonomous => {
                    tracing::warn!(
                        target: "fleet.failover",
                        session = %session_id,
                        profile = %name,
                        "autonomous roster names an unknown profile — skipping it"
                    );
                }
                Err(error) => return Err(error),
            }
        }

        let names: Vec<String> = candidates.iter().map(|(name, _)| name.clone()).collect();
        let (ordered, demoted) = order_ladder(&names, autonomous, shared::failover::global());
        if !demoted.is_empty() {
            tracing::warn!(
                target: "fleet.failover",
                session = %session_id,
                primary = %names[0],
                demoted = ?demoted,
                "failover ladder reordered by provider health"
            );
        }

        let mut by_name: HashMap<String, ManagedAgent> = candidates.into_iter().collect();
        Ok(ordered
            .into_iter()
            .map(|name| {
                let entry = by_name
                    .remove(&name)
                    .expect("ordered names always come from the candidate list");
                (name, entry)
            })
            .collect())
    }

    /// A round counter for one dispatch ladder, seeded from `[agent.loop]`.
    /// Sites own their candidate walk — their dispatch futures differ — and
    /// drive it through [`Self::ladder_recycle`], so every site cycles by the
    /// same policy instead of re-deriving rounds, budget, and backoff.
    pub(super) fn ladder_walk(&self) -> shared::failover::RoundWalk {
        shared::failover::RoundWalk::new(self.failover_round_policy(), self.failover_turn_budget())
    }

    /// Whether the ladder may re-walk, sleeping the policy's backoff when it
    /// may. Returns `false` once the round count or the turn's remaining wall
    /// clock rules another round out. `round_cost` is what the round that just
    /// ended actually cost, so a ladder of fast failures re-walks while one
    /// that already burned the turn's budget stops.
    pub(super) async fn ladder_recycle(
        &self,
        walk: &mut shared::failover::RoundWalk,
        round_cost: std::time::Duration,
    ) -> bool {
        let Some(delay) = walk.next_round(round_cost) else {
            return false;
        };
        tracing::warn!(
            target: "fleet.failover",
            round = walk.round(),
            delay_secs = delay.as_secs(),
            spent_secs = walk.spent().as_secs(),
            "failover ladder exhausted this round; re-walking after backoff"
        );
        tokio::time::sleep(delay).await;
        true
    }

    /// The compiled round policy for dispatch ladders, read from
    /// `[agent.loop]`. `RoundPolicy::effective()` is the single clamp
    /// authority, so a settings write stores what the operator typed.
    pub(super) fn failover_round_policy(&self) -> shared::failover::RoundPolicy {
        let Some(config) = self.shared_config() else {
            return shared::failover::RoundPolicy::default();
        };
        let loop_config = &config.agent.loop_config;
        shared::failover::RoundPolicy {
            max_rounds: loop_config.failover_max_rounds,
            backoff_base_seconds: loop_config.failover_backoff_base_seconds,
            backoff_cap_seconds: loop_config.failover_backoff_cap_seconds,
        }
        .effective()
    }

    /// The wall clock a dispatch ladder may spend before the turn's own
    /// watchdog would fire. An unset `max_turn_seconds` is the operator's
    /// unbounded opt-out, and the ladder honours it as unbounded.
    pub(super) fn failover_turn_budget(&self) -> std::time::Duration {
        self.shared_config()
            .and_then(|config| config.agent.loop_config.max_turn_seconds)
            .map(std::time::Duration::from_secs)
            .unwrap_or(std::time::Duration::MAX)
    }

    /// Adaptive scoring is opt-in: only a request that explicitly names the
    /// Auto agent engages the per-message scorer. An agentless send resolves
    /// through the default chain (explicit → session pin → project default →
    /// global default) — a configured default or a thread pin must win over
    /// silent re-routing, and `[brain_router] enabled` alone must not turn
    /// every internal send (goal continuations, queue drains) into a scored
    /// pick that can override the operator's choice.
    pub(super) fn should_route_adaptively(&self, requested: Option<&str>) -> bool {
        requested
            .map(str::trim)
            .is_some_and(|value| value == AUTO_AGENT_ID)
    }

    pub(super) fn route_agent(&self, message: &str, has_images: bool) -> Result<String> {
        if !self.routing_enabled {
            return self
                .default_agent
                .clone()
                .ok_or_else(|| Error::Agent("No default agent configured".to_string()));
        }
        let task = RouteTask::classify(message, has_images);
        self.agents
            .iter()
            .map(|(id, agent)| (self.route_score(id, agent, task), id))
            .max_by_key(|(score, id)| (*score, (*id).clone()))
            .map(|(_, id)| id.clone())
            .ok_or_else(|| Error::Agent("No agent candidates available".to_string()))
    }

    pub(super) fn route_score(&self, id: &str, agent: &ManagedAgent, task: RouteTask) -> i32 {
        let mut score = 0;
        if self.default_agent.as_deref() == Some(id) {
            score += 1;
        }
        if self.prefer_local && agent.provider_type == ProviderType::Local {
            score += 40;
        }
        if agent.provider_type != ProviderType::Local {
            score += match task {
                RouteTask::Planning | RouteTask::LongContext => 30,
                RouteTask::Vision => 45,
                RouteTask::QuickChat => 0,
            };
        }
        if !agent.compact_mode {
            score += match task {
                RouteTask::Planning | RouteTask::LongContext => 25,
                RouteTask::Vision => 10,
                RouteTask::QuickChat => 0,
            };
        }
        if agent.max_iterations.load(Ordering::Relaxed) >= 15 {
            score += match task {
                RouteTask::Planning => 10,
                _ => 0,
            };
        }
        if task == RouteTask::Vision && agent.vision {
            score += 25;
        }
        score += model_route_score(&agent.model, task);
        score
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn chain_prefers_the_roster_only_when_autonomous() {
        let roster = names(&["beta", "gamma"]);
        let fallback = names(&["delta"]);
        assert_eq!(
            failover_chain(true, Some(&roster), &fallback),
            names(&["beta", "gamma"])
        );
        // Autonomous without a roster (or with an all-invalid one, which the
        // accessor reads as None) keeps the configured chain.
        assert_eq!(failover_chain(true, None, &fallback), names(&["delta"]));
        // Attended: the stored roster never overrides the configured chain.
        assert_eq!(
            failover_chain(false, Some(&roster), &fallback),
            names(&["delta"])
        );
    }

    #[test]
    fn attended_ladder_keeps_the_primary_first_even_when_tripped() {
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_failure("primary");
        breaker.record_failure("beta");
        let (ordered, demoted) =
            order_ladder(&names(&["primary", "beta", "gamma"]), false, &breaker);
        assert_eq!(
            ordered,
            names(&["primary", "gamma", "beta"]),
            "an explicit pick outranks health bookkeeping — only the chain reorders"
        );
        assert_eq!(demoted, names(&["beta"]));
    }

    #[test]
    fn autonomous_ladder_demotes_a_tripped_primary() {
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_failure("primary");
        let (ordered, demoted) =
            order_ladder(&names(&["primary", "beta", "gamma"]), true, &breaker);
        assert_eq!(
            ordered,
            names(&["beta", "gamma", "primary"]),
            "autonomous mode trades the cache re-bill for availability"
        );
        assert_eq!(demoted, names(&["primary"]));
    }

    #[test]
    fn autonomous_recall_never_outranks_a_healthy_pin() {
        // The breaker's success map is process-wide: a dispatch in any other
        // session stamps it. Recall may reorder the chain, but a healthy
        // pinned primary must still lead, or one session's provider success
        // silently decides every other session's brain.
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_success("gamma");
        let (ordered, demoted) =
            order_ladder(&names(&["primary", "beta", "gamma"]), true, &breaker);
        assert_eq!(
            ordered,
            names(&["primary", "gamma", "beta"]),
            "the pin keeps the lead; recall only reorders the chain below it"
        );
        assert!(demoted.is_empty());
    }

    #[test]
    fn autonomous_recall_orders_the_whole_ladder_once_the_pin_is_demoted() {
        // Availability still wins over the pin: a tripped primary is behind
        // the healthy chain, and there recall may pick the last-known-good.
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_failure("primary");
        breaker.record_success("gamma");
        let (ordered, demoted) =
            order_ladder(&names(&["primary", "beta", "gamma"]), true, &breaker);
        assert_eq!(ordered, names(&["gamma", "beta", "primary"]));
        assert_eq!(demoted, names(&["primary"]));
    }

    #[test]
    fn image_turn_excludes_non_vision_chain_candidates() {
        // A text turn admits every candidate.
        assert!(chain_entry_allowed(false, false));
        assert!(chain_entry_allowed(false, true));
        // An image turn admits only vision-capable candidates — a text-only
        // fallback (e.g. a profile that 404s on image input) must be dropped
        // rather than serve a turn it cannot accept.
        assert!(chain_entry_allowed(true, true));
        assert!(
            !chain_entry_allowed(true, false),
            "a non-vision profile must never take an image turn"
        );
    }
}
