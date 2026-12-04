//! Terminal provider-failure triage for chat runs.
//!
//! The two-week real bucket (29 terminal `llm_error` chat runs): 11× HTTP
//! 400 invalid_request — the `reasoning_content` replay class, where the
//! provider refuses re-sent thinking and every resend fails identically —
//! plus upstream 5xx, 401 credentials, and free-tier 404 model walls. Swarm
//! and consult walk profiles on transport failure; a chat run's provider is
//! immutable for its agent generation, so the run terminally fails and the
//! operator is left staring at a raw error string with no next step.
//!
//! This module is the single seam at that terminal site: classify the
//! failure, and when the class has an actionable lever, (a) write a
//! transcript-visible operator hint naming it, and (b) for the
//! reasoning-replay class — where the fix is deterministic and session-local
//! — apply `reasoning_replay_window = 0` to the session so the resend
//! actually succeeds instead of hitting the same 400. Mid-run profile
//! failover is deliberately NOT attempted: the provider client is frozen per
//! generation by design, and swapping it mid-run risks exactly the
//! cross-provider message-shape 400s this triage exists to end.

use shared::error::Error;
use shared::types::{
    apply_reasoning_replay_window, autonomous_mode, reasoning_replay_window_override,
    session_roster, Message, SessionId,
};

use crate::types::{Agent, AgentRouteContext, OxLoopEvent};

/// The coarse failure classes with an operator-facing next step. `Other`
/// covers everything else (degenerate-loop aborts, parse failures, config
/// errors) — those already have specific messaging at their terminal sites
/// and would only be noised up by a generic hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderFailureClass {
    /// HTTP 400 whose body names reasoning — the provider refuses replayed
    /// `reasoning_content` in the request history.
    ReasoningReplay,
    /// HTTP 400 that demands reasoning back — a thinking-mode endpoint
    /// refusing a history whose earlier assistant turns carry no
    /// `reasoning_content`. The inverse failure, and the inverse lever: the
    /// `reasoning_replay_window = 0` fix for `ReasoningReplay` is what makes
    /// this one permanent.
    ReasoningDemand,
    /// 401/403 — credentials rejected.
    Auth,
    /// 404 — the model is not available on this profile (free-tier wall,
    /// retired model).
    ModelUnavailable,
    /// 429 — rate-limited past the retry budget.
    RateLimit,
    /// 5xx — upstream provider failure past the retry budget.
    Upstream,
    /// Transport-level failure (timeout, refused connection).
    Network,
    /// The provider ended the turn with no content and no tool call, past the
    /// run's recovery re-prompts. Not a transport error: the answer is a
    /// provider-side empty response, and the terminal site supplies the
    /// ladder's spend so the notice can name the budget it exhausted.
    EmptyFinal,
    /// Anything without an actionable lever.
    Other,
}

impl ProviderFailureClass {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ReasoningReplay => "reasoning_replay",
            Self::ReasoningDemand => "reasoning_demand",
            Self::Auth => "auth",
            Self::ModelUnavailable => "model_unavailable",
            Self::RateLimit => "rate_limit",
            Self::Upstream => "upstream_5xx",
            Self::Network => "network",
            Self::EmptyFinal => "empty_final",
            Self::Other => "other",
        }
    }
}

/// Extract the HTTP status from a provider error message. The provider layer
/// renders status failures as `HTTP error: <code> …` (see
/// `llm_providers::openai::retry::http_status_error`), which is the only
/// machine-readable status surface an `Error::Llm` carries.
fn http_status(message: &str) -> Option<u16> {
    let at = message.find("HTTP error: ")? + "HTTP error: ".len();
    let digits: String = message[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn mentions_reasoning(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("reasoning")
}

/// A 400 that *demands* reasoning back — the inverse of the class
/// `mentions_reasoning` alone can see, and the one whose lever is opposite: the
/// endpoint refuses a history whose earlier assistant turns carry no
/// `reasoning_content` ("[missing_required_parameter] Missing required
/// parameter: 'messages[6].reasoning_content' … send back the
/// 'reasoning_content' returned with that message", "The `reasoning_content` in
/// the thinking mode must be passed back to the API"). Matched positively on
/// the field name plus a demand verb, so a plain *refusal* ("reasoning_content
/// is not supported in input messages") never lands here and never loses its
/// own lever.
fn demands_reasoning_back(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("reasoning_content")
        && (lower.contains("must be passed back")
            || lower.contains("send back")
            || lower.contains("missing_required_parameter"))
}

/// A 404 whose body names a capability filter — the provider's routing funnel
/// dropped every endpoint because the request carries something the model
/// cannot serve (image input and friends). This is a property of the
/// request/model pair, not of availability: resending the same turn to the
/// same model fails identically, so the hint must say "switch models" rather
/// than "wait and retry".
fn capability_mismatch_404(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("no endpoints found that support")
        || (lower.contains("routing_funnel") && lower.contains("failed_routing_step"))
}

/// What the terminal site knows about the run's routing, threaded into the
/// `model_unavailable` hint so the thread names the failover truth instead of
/// leaving the operator to guess why an autonomous session halted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoutingFacts {
    /// The run ran on an explicit operator pick (`route_mode == "manual"`) —
    /// a pinned run's dispatch ladder is the pinned profile alone, never the
    /// roster.
    pub(crate) pinned: bool,
    pub(crate) autonomous: bool,
    /// `oxagent.roster` as configured; empty when the session arms no roster.
    pub(crate) roster: Vec<String>,
}

/// A bounded retry ladder's spend, supplied by the terminal site that owns the
/// budget. The notice names it so the operator can tell a spent allowance —
/// where a resend or a different profile is the only lever — from a single
/// failed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetryBudget {
    /// Re-prompts this run already spent.
    pub(crate) spent: u8,
    /// Re-prompts this run may spend in total.
    pub(crate) limit: u8,
}

impl RetryBudget {
    /// The operator-facing remainder: spent, total, and what is left.
    fn describe(self) -> String {
        format!(
            "{} of {} recovery re-prompts, {} left",
            self.spent,
            self.limit,
            self.limit.saturating_sub(self.spent)
        )
    }
}

/// Classify a terminal provider error by its rendered message. Pure — the
/// unit of every test below.
pub(crate) fn classify_provider_failure(message: &str) -> ProviderFailureClass {
    match http_status(message) {
        Some(code @ 400..=499) => match code {
            401 | 403 => ProviderFailureClass::Auth,
            404 => ProviderFailureClass::ModelUnavailable,
            429 => ProviderFailureClass::RateLimit,
            // Order matters: a demand body names the field too, so the demand
            // arm must be tested before the catch-all `mentions_reasoning`.
            _ if demands_reasoning_back(message) => ProviderFailureClass::ReasoningDemand,
            _ if mentions_reasoning(message) => ProviderFailureClass::ReasoningReplay,
            _ => ProviderFailureClass::Other,
        },
        Some(500..=599) => ProviderFailureClass::Upstream,
        _ => {
            let lower = message.to_lowercase();
            if lower.contains("empty response") {
                ProviderFailureClass::EmptyFinal
            } else if lower.contains("timed out")
                || lower.contains("request failed")
                || lower.contains("connection")
            {
                ProviderFailureClass::Network
            } else {
                ProviderFailureClass::Other
            }
        }
    }
}

/// The transcript-visible operator hint for a classified failure. `None` for
/// `Other` (no actionable lever — the terminal site's own event already says
/// what happened) and for `EmptyFinal`, whose copy must name the ladder's
/// spend and is therefore built by [`empty_final_hint`] where the budget is
/// known. Every class that lands here is a TERMINAL site: the run is over and
/// nothing is running, so the hint leads with that halt state — an operator
/// returning hours later must never read it as an in-flight wait.
/// `message` is the rendered provider error (the `model_unavailable` arm
/// reads its body to split capability mismatch from plain unavailability);
/// `routing` carries the pin/roster facts that arm names failover with.
pub(crate) fn provider_failure_hint(
    class: ProviderFailureClass,
    replay_window_pinned: bool,
    message: &str,
    routing: Option<&RoutingFacts>,
) -> Option<String> {
    match class {
        ProviderFailureClass::ReasoningReplay => {
            let lever = if replay_window_pinned {
                // An explicit pin outranks every automatic lever, so the fix
                // is the operator's: lower or clear it.
                "This session has `reasoning_replay_window` explicitly pinned — clear it \
                 (`PATCH /api/v1/sessions/:id/reasoning-replay-window` with `null`) or lower \
                 the value, then resend."
            } else {
                "Applied for this session: `reasoning_replay_window = 0` (reasoning is still \
                 persisted and shown — it is just not re-sent to the provider). Resend the \
                 message and the run should clear. To restore replay later, `PATCH \
                 /api/v1/sessions/:id/reasoning-replay-window` with `null`."
            };
            Some(format!(
                "Run halted — the provider rejected replayed reasoning in the request \
                 (HTTP 400). {lever}"
            ))
        }
        ProviderFailureClass::ReasoningDemand => {
            // The inverse of the arm above — and the reason the two are not
            // one class: this endpoint WANTS reasoning replayed, so the
            // `reasoning_replay_window = 0` self-heal is the one lever that
            // must never be written here (a stripped replay is what makes the
            // demand unsatisfiable, permanently). The provider layer's
            // per-profile accommodation replays reasoning-less assistant turns
            // with an explicit placeholder and arms on this same 400, so
            // landing here means that retry either did not apply on this wire
            // or did not satisfy the endpoint: the hint names the operator's
            // levers and mutates nothing.
            let mut hint = String::from(
                "Run halted — this endpoint demands `reasoning_content` on every replayed \
                 assistant turn (HTTP 400), and an earlier turn in this history carries none. \
                 Nothing is running; the thread is yours.",
            );
            if replay_window_pinned {
                hint.push_str(
                    " This session pins `reasoning_replay_window`, which caps — or at `0` strips \
                     — reasoning before it reaches the provider. Clear the pin (`PATCH \
                     /api/v1/sessions/:id/reasoning-replay-window` with `null`) so the turns \
                     that do have reasoning are sent back, then resend.",
                );
            } else {
                hint.push_str(
                    " The harness replays such turns with an explicit placeholder; if the resend \
                     fails identically, run `/model <name>` to pin a profile that does not \
                     enforce the demand, or start a fresh thread.",
                );
            }
            Some(hint)
        }
        ProviderFailureClass::Auth => Some(
            "Run halted — the profile's credentials were rejected (HTTP 401/403). Fix the \
             profile's API key in Providers settings (or `oxagent secrets`), or run \
             `/model <name>` to pin a profile with valid credentials, then resend."
                .to_string(),
        ),
        ProviderFailureClass::ModelUnavailable => {
            let mut hint = String::from(
                "Run halted — the model is not available on this profile (HTTP 404). \
                 Nothing is running; the thread is yours.",
            );
            if capability_mismatch_404(message) {
                hint.push_str(
                    " The request carries something this model cannot serve (an image or a \
                     similar capability filter), so resending to this model fails \
                     identically.",
                );
            } else {
                hint.push_str(
                    " The model may be free-tier walled or retired; a resend can fail the \
                     same way.",
                );
            }
            let roster_named = routing
                .map(|facts| facts.autonomous && !facts.roster.is_empty())
                .unwrap_or(false);
            if roster_named {
                let facts = routing.expect("roster_named implies routing facts");
                if facts.pinned {
                    hint.push_str(&format!(
                        " Autonomous failover did not apply: the run carried your explicit \
                         model pin, and a pinned run never consults the roster ({}); \
                         mid-run failover is deliberately not attempted. `/model <name>` to \
                         pin a profile that serves the model — or clear the pin so the \
                         roster orders the next send — then resend.",
                        facts.roster.join(", ")
                    ));
                } else {
                    hint.push_str(
                        " The roster ordered the ladder at dispatch, but this failure \
                         landed mid-run, where failover is deliberately not attempted. \
                         `/model <name>` to pin a profile that serves the model, then \
                         resend.",
                    );
                }
            } else {
                hint.push_str(
                    " Run `/model` to list configured profiles and `/model <name>` to pin \
                     one that serves the model, then resend.",
                );
            }
            Some(hint)
        }
        ProviderFailureClass::RateLimit => Some(
            "Run halted — rate-limited (HTTP 429) past the retry budget. Wait a moment and \
             resend, or `/model <name>` to spread load onto another profile."
                .to_string(),
        ),
        ProviderFailureClass::Upstream => Some(
            "Run halted — upstream 5xx failures past the retry budget. Resend shortly, or \
             `/model <name>` to switch to a healthy profile."
                .to_string(),
        ),
        ProviderFailureClass::Network => Some(
            "Run halted — the endpoint could not be reached. Check the profile's base URL \
             and network path, or `/model <name>` to switch profiles, then resend."
                .to_string(),
        ),
        ProviderFailureClass::Other => None,
        ProviderFailureClass::EmptyFinal => None,
    }
}

/// The `empty_final` hint. The retry ladder's spend belongs to the runner, so
/// this class's copy is built where the budget is known: the operator must see
/// that the allowance — not a single request — is what ran out, and that a
/// resend or a different profile is the remaining lever.
pub(crate) fn empty_final_hint(budget: RetryBudget) -> String {
    format!(
        "Run halted — the provider ended the turn with an empty response (no content, no tool \
         call) and the retry ladder is spent: {}. Nothing is running; the thread is yours. \
         Resend, or `/model <name>` to pin a profile that returns content.",
        budget.describe()
    )
}

impl Agent {
    /// Terminal-site triage: classify the provider error that just failed the
    /// run, and for every class with a lever, leave the operator a
    /// transcript-visible hint (plus, for the reasoning-replay class, the
    /// applied fix). `route` is the run's routing context — read for the
    /// `model_unavailable` arm only, where the hint names whether an explicit
    /// pin blocked the autonomous roster. `retry_budget` is the spend of the
    /// ladder that just exhausted, supplied by the terminal site that owns it,
    /// so the `empty_final` notice can name what is left instead of a bare
    /// error. Best-effort by contract — nothing here may fail the run's own
    /// error propagation.
    pub(crate) async fn attach_provider_failure_hint(
        &self,
        session_id: &SessionId,
        iteration: usize,
        error: &Error,
        route: Option<&AgentRouteContext>,
        retry_budget: Option<RetryBudget>,
    ) {
        let rendered = error.to_string();
        let class = classify_provider_failure(&rendered);
        if class == ProviderFailureClass::Other {
            return;
        }

        let mut replay_window_pinned = false;
        let mut auto_applied = false;
        let mut routing: Option<RoutingFacts> = None;
        let metadata = self.memory.get_session_metadata(session_id).await;
        // Read once, for both reasoning classes: an explicit pin outranks every
        // automatic lever, and `ReasoningDemand` needs the fact without ever
        // writing it.
        let explicit_window = metadata
            .as_ref()
            .map(|meta| reasoning_replay_window_override(meta).is_some())
            .unwrap_or(false);
        if class == ProviderFailureClass::ReasoningReplay {
            if explicit_window {
                replay_window_pinned = true;
            } else {
                // The failure is deterministic on the request shape: without
                // this change every resend hits the same 400. Window 0 strips
                // all reasoning replay for the session; reasoning persistence
                // and UI surfacing are unaffected.
                match self
                    .memory
                    .update_session_metadata(session_id, |meta| {
                        apply_reasoning_replay_window(meta, Some(0));
                    })
                    .await
                {
                    Ok(()) => auto_applied = true,
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            session = %session_id,
                            "failed to apply the reasoning-replay recovery override"
                        );
                    }
                }
            }
        } else if class == ProviderFailureClass::ReasoningDemand {
            // Read-only, deliberately. The demand's lever is the inverse of the
            // refusal's: stripping replay (`reasoning_replay_window = 0`) is
            // precisely what makes the demand unsatisfiable on the next send, so
            // this class writes no override and the hint names the pin instead.
            replay_window_pinned = explicit_window;
        } else if class == ProviderFailureClass::ModelUnavailable {
            routing = metadata.map(|meta| RoutingFacts {
                pinned: route.is_some_and(|route| route.route_mode == "manual"),
                autonomous: autonomous_mode(&meta),
                roster: session_roster(&meta).unwrap_or_default(),
            });
        }

        let hint = match class {
            // The empty-response copy names the ladder's spend, which only the
            // terminal site that owns the budget can state.
            ProviderFailureClass::EmptyFinal => {
                let Some(budget) = retry_budget else {
                    return;
                };
                Some(empty_final_hint(budget))
            }
            _ => provider_failure_hint(class, replay_window_pinned, &rendered, routing.as_ref()),
        };
        let Some(hint) = hint else {
            return;
        };
        self.memory
            .append_message(session_id, Message::system(hint))
            .await;
        let (pinned, autonomous) = routing
            .as_ref()
            .map_or((false, false), |facts| (facts.pinned, facts.autonomous));
        let mut payload = serde_json::json!({
            "class": class.as_str(),
            "auto_applied": auto_applied,
            "pinned": pinned,
            "autonomous": autonomous,
        });
        if let Some(budget) = retry_budget {
            payload["retry_budget"] = serde_json::json!({
                "spent": budget.spent,
                "limit": budget.limit,
                "remaining": budget.limit.saturating_sub(budget.spent),
            });
        }
        self.push_oxloop_event(
            session_id,
            OxLoopEvent::new(
                "oxloop.provider_unhealthy",
                Some(iteration),
                format!(
                    "Provider failure class {} — operator hint written to the thread",
                    class.as_str()
                ),
            )
            .with_payload(payload),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_the_reasoning_replay_400() {
        let message = "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"reasoning_content \
                       is not supported in input messages\"}}";
        assert_eq!(
            classify_provider_failure(message),
            ProviderFailureClass::ReasoningReplay
        );
    }

    #[test]
    fn a_400_without_reasoning_is_not_the_replay_class() {
        // Context-overflow and other request-shape 400s have their own
        // recovery paths; the hint must not claim the replay lever.
        let message = "HTTP error: 400 Bad Request: this model's maximum context length is \
                       128000 tokens";
        assert_eq!(
            classify_provider_failure(message),
            ProviderFailureClass::Other
        );
    }

    #[test]
    fn classifies_auth_model_and_rate_buckets() {
        assert_eq!(
            classify_provider_failure("HTTP error: 401 Unauthorized: invalid api key"),
            ProviderFailureClass::Auth
        );
        assert_eq!(
            classify_provider_failure("HTTP error: 403 Forbidden: quota"),
            ProviderFailureClass::Auth
        );
        assert_eq!(
            classify_provider_failure("HTTP error: 404 Not Found: model not found"),
            ProviderFailureClass::ModelUnavailable
        );
        assert_eq!(
            classify_provider_failure("HTTP error: 429 Too Many Requests"),
            ProviderFailureClass::RateLimit
        );
    }

    #[test]
    fn classifies_upstream_and_network_shapes() {
        assert_eq!(
            classify_provider_failure("HTTP error: 503 Service Unavailable"),
            ProviderFailureClass::Upstream
        );
        assert_eq!(
            classify_provider_failure("Request failed: connection refused"),
            ProviderFailureClass::Network
        );
        assert_eq!(
            classify_provider_failure("LLM error: request timed out after 60s"),
            ProviderFailureClass::Network
        );
    }

    #[test]
    fn degenerate_failures_classify_other_and_carry_no_hint() {
        assert_eq!(
            classify_provider_failure("Degenerate loop: the same tool call repeated"),
            ProviderFailureClass::Other
        );
        assert_eq!(
            provider_failure_hint(ProviderFailureClass::Other, false, "", None),
            None
        );
    }

    #[test]
    fn an_empty_final_response_is_its_own_class_with_a_budget_naming_hint() {
        assert_eq!(
            classify_provider_failure("Provider returned an empty response after 2 retries"),
            ProviderFailureClass::EmptyFinal
        );
        // The ladder's spend is the lever's whole truth: the operator has to
        // read that the allowance ran out, not that one request failed.
        let hint = empty_final_hint(RetryBudget { spent: 2, limit: 2 });
        assert!(hint.contains("2 of 2 recovery re-prompts"), "{hint}");
        assert!(hint.contains("0 left"), "{hint}");
        assert!(hint.contains("/model <name>"), "{hint}");
        // Without a supplied budget the class owns no copy of its own: the
        // header table stays budget-free by construction.
        assert_eq!(
            provider_failure_hint(ProviderFailureClass::EmptyFinal, false, "", None),
            None
        );
    }

    #[test]
    fn replay_hint_names_the_applied_fix_or_the_pin() {
        let applied =
            provider_failure_hint(ProviderFailureClass::ReasoningReplay, false, "", None).unwrap();
        assert!(applied.contains("reasoning_replay_window = 0"), "{applied}");
        assert!(applied.contains("Resend the message"), "{applied}");

        let pinned =
            provider_failure_hint(ProviderFailureClass::ReasoningReplay, true, "", None).unwrap();
        assert!(pinned.contains("pinned"), "{pinned}");
        assert!(!pinned.contains("Applied for this session"), "{pinned}");
    }

    #[test]
    fn classifies_the_reasoning_demand_400_apart_from_the_refusal() {
        // The inverse polarity, and a distinct class on purpose: landing in
        // `ReasoningReplay` would apply `reasoning_replay_window = 0`, which is
        // exactly what leaves this demand permanently unsatisfiable.
        let per_message = "HTTP error: 400 Bad Request: {\"error\":{\"type\":\
                           \"invalid_request_error\",\"param\":\"messages[6].reasoning_content\",\
                           \"message\":\"Upstream request failed: [missing_required_parameter] \
                           Missing required parameter: 'messages[6].reasoning_content'. This \
                           model needs the reasoning of every earlier assistant message: send \
                           back the 'reasoning_content' returned with that message.\"}}";
        assert_eq!(
            classify_provider_failure(per_message),
            ProviderFailureClass::ReasoningDemand
        );
        assert_eq!(
            classify_provider_failure(
                "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"Error from provider \
                 (Console Go): Upstream request failed: [invalid_request_error] The \
                 `reasoning_content` in the thinking mode must be passed back to the API.\"}}"
            ),
            ProviderFailureClass::ReasoningDemand
        );
    }

    #[test]
    fn the_refusal_keeps_its_own_class_and_lever() {
        // A refusal names the field but demands nothing back, so the positive
        // demand matcher must not claim it — the window-0 self-heal is that
        // class's only lever.
        for refusal in [
            "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"reasoning_content is not \
             supported in input messages\"}}",
            "HTTP error: 400 Bad Request: reasoning_content is not a valid field",
        ] {
            assert_eq!(
                classify_provider_failure(refusal),
                ProviderFailureClass::ReasoningReplay,
                "{refusal}"
            );
            assert!(!demands_reasoning_back(refusal), "{refusal}");
        }
    }

    #[test]
    fn demand_hint_names_the_pin_it_must_not_write() {
        let unpinned =
            provider_failure_hint(ProviderFailureClass::ReasoningDemand, false, "", None).unwrap();
        assert!(unpinned.starts_with("Run halted —"), "{unpinned}");
        assert!(
            unpinned.contains("demands `reasoning_content`"),
            "{unpinned}"
        );
        assert!(
            !unpinned.contains("reasoning_replay_window = 0"),
            "the demand hint must never present the inverted lever as applied: {unpinned}"
        );

        let pinned =
            provider_failure_hint(ProviderFailureClass::ReasoningDemand, true, "", None).unwrap();
        assert!(pinned.contains("Clear the pin"), "{pinned}");
    }

    #[test]
    fn hints_lead_with_the_halt_state() {
        // Every hint lands at a terminal site — a run that is OVER. The
        // wording must never read as an in-flight wait.
        for class in [
            ProviderFailureClass::ReasoningReplay,
            ProviderFailureClass::ReasoningDemand,
            ProviderFailureClass::Auth,
            ProviderFailureClass::ModelUnavailable,
            ProviderFailureClass::RateLimit,
            ProviderFailureClass::Upstream,
            ProviderFailureClass::Network,
        ] {
            let hint = provider_failure_hint(class, false, "HTTP error: 404", None).unwrap();
            assert!(
                hint.starts_with("Run halted —"),
                "{class:?} hint must lead with the halt, got: {hint}"
            );
        }
    }

    #[test]
    fn capability_404_bodies_split_from_plain_unavailability() {
        let funnel = "HTTP error: 404 Not Found: {\"error\":{\"message\":\"No endpoints \
                      found that support image input\",\"metadata\":{\"routing_funnel\":[], \
                      \"failed_routing_step\":\"Filter by Image Support\"}}}";
        assert!(capability_mismatch_404(funnel));
        assert!(!capability_mismatch_404(
            "HTTP error: 404 Not Found: model not found"
        ));
    }

    #[test]
    fn model_unavailable_hint_splits_capability_from_availability() {
        let funnel = "HTTP error: 404 Not Found: No endpoints found that support image input";
        let hint =
            provider_failure_hint(ProviderFailureClass::ModelUnavailable, false, funnel, None)
                .unwrap();
        assert!(hint.contains("fails identically"), "{hint}");
        assert!(!hint.contains("free-tier walled"), "{hint}");

        let plain = provider_failure_hint(
            ProviderFailureClass::ModelUnavailable,
            false,
            "HTTP error: 404 Not Found: model not found",
            None,
        )
        .unwrap();
        assert!(plain.contains("free-tier walled"), "{plain}");
        assert!(!plain.contains("fails identically"), "{plain}");
    }

    #[test]
    fn model_unavailable_hint_names_a_pin_blocking_the_roster() {
        let funnel = "HTTP error: 404 Not Found: No endpoints found that support image input";
        let routing = RoutingFacts {
            pinned: true,
            autonomous: true,
            roster: vec!["longcat_big".into(), "ling_big".into()],
        };
        let hint = provider_failure_hint(
            ProviderFailureClass::ModelUnavailable,
            false,
            funnel,
            Some(&routing),
        )
        .unwrap();
        assert!(hint.contains("Autonomous failover did not apply"), "{hint}");
        assert!(hint.contains("explicit model pin"), "{hint}");
        assert!(
            hint.contains("never consults the roster (longcat_big, ling_big)"),
            "{hint}"
        );
    }

    #[test]
    fn model_unavailable_hint_names_the_ladder_when_unpinned() {
        let routing = RoutingFacts {
            pinned: false,
            autonomous: true,
            roster: vec!["longcat_big".into()],
        };
        let hint = provider_failure_hint(
            ProviderFailureClass::ModelUnavailable,
            false,
            "HTTP error: 404 Not Found: model not found",
            Some(&routing),
        )
        .unwrap();
        assert!(hint.contains("roster ordered the ladder"), "{hint}");
        assert!(hint.contains("mid-run"), "{hint}");
    }

    #[test]
    fn model_unavailable_hint_without_a_roster_keeps_the_model_lever() {
        let hint = provider_failure_hint(
            ProviderFailureClass::ModelUnavailable,
            false,
            "HTTP error: 404 Not Found: model not found",
            None,
        )
        .unwrap();
        assert!(hint.contains("`/model`"), "{hint}");
        assert!(!hint.contains("roster"), "{hint}");
    }
}
