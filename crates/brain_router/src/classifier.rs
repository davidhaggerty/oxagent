//! The classifier engine: one typed
//! `Choice` over the candidate roster, answered by a bound decision provider
//! — hosted (Jev) or offline (sidecar), no decoder call. The degrade
//! contract mirrors [`crate::prompt::PromptRouter`]: any provider failure,
//! incomplete answer, or wrong answer shape falls back to the deterministic
//! engine, so a `route` call always returns a decision.

use std::fmt;
use std::time::Instant;

use shared::brain_router::{RouterDecision, RouterRequest};
use shared::decisions::{AnswerValue, DecisionProvider, Question};
use shared::error::Result;

use crate::deterministic::DeterministicRouter;
use crate::router_engine::RouterEngine;

pub struct ClassifierRouter {
    provider: Arc<dyn DecisionProvider>,
    fallback: Arc<DeterministicRouter>,
    max_message_chars: usize,
}

impl ClassifierRouter {
    pub fn new(
        provider: Arc<dyn DecisionProvider>,
        max_message_chars: usize,
        fallback: Arc<DeterministicRouter>,
    ) -> Self {
        Self {
            provider,
            fallback,
            max_message_chars,
        }
    }

    /// The routing Choice: instructions carry the roster + context (the same
    /// signals the prompt engine's user turn carries — role, model, cohort
    /// overrides, attachments, bounded recent context); the state is the
    /// message itself. Options ARE the candidate names in request order, so
    /// the answer index maps back without a lookup table.
    fn question(&self, request: &RouterRequest) -> Question {
        use shared::brain_router::BrainRole;
        let roster = request
            .available_brains
            .iter()
            .map(|candidate| {
                let role = match candidate.role {
                    BrainRole::Small => "small",
                    BrainRole::Big => "big",
                };
                let mut extras = vec![];
                if candidate.execution_only {
                    extras.push("execution-only (overflow)".to_string());
                }
                if candidate.priority != 0 {
                    extras.push(format!("priority {:+}", candidate.priority));
                }
                let extras = if extras.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", extras.join(", "))
                };
                format!(
                    "- {}: {} brain using model {}{extras}",
                    candidate.name, role, candidate.model
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let context_block = match &request.session_context {
            Some(context) if !context.trim().is_empty() => format!(
                "Recent conversation so far:\n{}\n\n",
                crate::prompt::truncate(context, self.max_message_chars)
            ),
            _ => String::new(),
        };
        // Closed-loop feedback, same wording as the prompt engine: a prior
        // misroute is the strongest single signal for this turn.
        let prior_block = match &request.prior_outcome {
            Some(prior) if prior.status != shared::brain_router::PriorRouterStatus::Completed => {
                let role = match prior.chosen_role {
                    shared::brain_router::BrainRole::Small => "small",
                    shared::brain_router::BrainRole::Big => "big",
                };
                let outcome = match prior.status {
                    shared::brain_router::PriorRouterStatus::Failed => "failed",
                    shared::brain_router::PriorRouterStatus::Cancelled => "was cancelled",
                    shared::brain_router::PriorRouterStatus::Completed => "completed",
                };
                format!(
                    "Note: the previous turn was routed to the {role} brain and {outcome}. \
                     Avoid repeating a brain that just failed.\n\n"
                )
            }
            _ => String::new(),
        };
        let attachments = if request.has_attachments {
            "\nThe message includes file attachments (images or PDFs)."
        } else {
            ""
        };
        Question::Choice {
            prompt: format!(
                "Which brain should handle this project-work message? Choose exactly ONE of \
                 the offered options by name.\n\n{prior_block}{context_block}Candidates:\n{roster}\n{attachments}"
            ),
            options: request
                .available_brains
                .iter()
                .map(|candidate| candidate.name.clone())
                .collect(),
        }
    }
}

// Manual Debug: the provider trait has no Debug supertrait (backends own
// their internals); the descriptor's kind/version carries the useful identity.
impl fmt::Debug for ClassifierRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let descriptor = self.provider.descriptor();
        f.debug_struct("ClassifierRouter")
            .field("provider", &descriptor.kind)
            .field("version", &descriptor.version)
            .field("max_message_chars", &self.max_message_chars)
            .finish()
    }
}

#[async_trait::async_trait]
impl RouterEngine for ClassifierRouter {
    async fn route(&self, request: &RouterRequest) -> Result<RouterDecision> {
        let start = Instant::now();
        let questions = vec![self.question(request)];
        // Bound the state the same way the prompt engine bounds its turn —
        // decision backends read state + instructions under a fixed budget.
        let state = crate::prompt::truncate(&request.message, self.max_message_chars);
        let decision = match self.provider.ask(&state, &questions).await {
            Ok(answers) => match answers.iter().find(|answer| answer.question == 0) {
                Some(answer) => match &answer.value {
                    AnswerValue::Choice { index, probability } => request
                        .available_brains
                        .get(*index)
                        .map(|chosen| {
                            let descriptor = self.provider.descriptor();
                            RouterDecision {
                                chosen_agent: chosen.name.clone(),
                                chosen_role: chosen.role,
                                strategy: "classifier",
                                confidence: probability.clamp(0.0, 1.0) as f32,
                                rationale: format!(
                                    "{} {}: p={:.2}",
                                    descriptor.kind, descriptor.version, probability
                                ),
                                // The decision call's spend is billed at the
                                // provider endpoint and is NOT recorded
                                // anywhere yet — `router_tokens` counts only
                                // the routed turn's LLM tokens, never a
                                // decision cost.
                                router_tokens: None,
                                router_latency_ms: start.elapsed().as_millis() as u64,
                            }
                        })
                        .or_else(|| {
                            tracing::warn!(
                                index,
                                brains = request.available_brains.len(),
                                "classifier engine answered an index outside the roster; \
                                 degrading to deterministic"
                            );
                            None
                        }),
                    other => {
                        tracing::warn!(
                            ?other,
                            "classifier engine answered a non-Choice shape; degrading to \
                             deterministic"
                        );
                        None
                    }
                },
                None => {
                    tracing::warn!(
                        "classifier engine returned no answer for the routing question; \
                         degrading to deterministic"
                    );
                    None
                }
            },
            Err(error) => {
                tracing::warn!(
                    %error,
                    "classifier engine decision call failed; degrading to deterministic"
                );
                None
            }
        };
        match decision {
            Some(decision) => Ok(decision),
            // No provider-failure paths reach the run: everything masked
            // above degrades here. The deterministic fallback's one error
            // (empty roster) is genuinely unroutable and the caller's to
            // surface — masking it would fabricate a decision.
            None => self.fallback.route(request).await,
        }
    }

    fn strategy_name(&self) -> &'static str {
        "classifier"
    }
}

use std::sync::Arc;

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use shared::brain_router::{BrainCandidate, BrainProviderType, BrainRole, RouterRequest};
    use shared::decisions::{Answer, Calibration, DecisionDescriptor, QuestionKind};
    use shared::error::Result as SharedResult;

    /// Canned-answer provider: returns a fixed Choice (or errors / answers
    /// the wrong shape) to drive each degrade path deterministically.
    struct StubProvider {
        behavior: Behavior,
    }

    enum Behavior {
        Choice {
            index: usize,
            probability: f64,
        },
        Error,
        WrongShape,
        /// A valid Choice whose index points outside the roster.
        OutOfRoster,
        /// A well-shaped answer set that omits the routing question.
        EmptyAnswers,
    }

    #[async_trait]
    impl DecisionProvider for StubProvider {
        fn descriptor(&self) -> DecisionDescriptor {
            DecisionDescriptor {
                kind: "stub".to_string(),
                version: "stub-1".to_string(),
                offline: true,
                deterministic: true,
                calibration: Calibration::Score,
                supports: vec![QuestionKind::Choice],
            }
        }

        async fn ask(&self, _state: &str, _questions: &[Question]) -> SharedResult<Vec<Answer>> {
            match self.behavior {
                Behavior::Choice { index, probability } => Ok(vec![Answer {
                    question: 0,
                    value: AnswerValue::Choice { index, probability },
                }]),
                Behavior::Error => Err(shared::error::Error::Gateway(
                    "stub decision failure".to_string(),
                )),
                Behavior::WrongShape => Ok(vec![Answer {
                    question: 0,
                    value: AnswerValue::Bool { probability: 0.5 },
                }]),
                Behavior::OutOfRoster => Ok(vec![Answer {
                    question: 0,
                    value: AnswerValue::Choice {
                        index: 99,
                        probability: 0.9,
                    },
                }]),
                Behavior::EmptyAnswers => Ok(Vec::new()),
            }
        }
    }

    fn candidate(name: &str, role: BrainRole) -> BrainCandidate {
        BrainCandidate {
            name: name.to_string(),
            role,
            provider_type: BrainProviderType::Cloud,
            model: format!("{name}-model"),
            priority: 0,
            execution_only: false,
        }
    }

    fn request() -> RouterRequest {
        RouterRequest {
            message: "refactor the schema layer".to_string(),
            has_attachments: false,
            available_brains: vec![
                candidate("small-a", BrainRole::Small),
                candidate("big-b", BrainRole::Big),
                candidate("small-c", BrainRole::Small),
            ],
            session_context: None,
            prior_outcome: None,
        }
    }

    fn router(behavior: Behavior) -> ClassifierRouter {
        ClassifierRouter::new(
            Arc::new(StubProvider { behavior }),
            4_000,
            Arc::new(DeterministicRouter::new(true)),
        )
    }

    #[tokio::test]
    async fn choice_maps_back_to_the_candidate_in_order() {
        let engine = router(Behavior::Choice {
            index: 1,
            probability: 0.78,
        });
        let decision = engine.route(&request()).await.unwrap();
        assert_eq!(decision.chosen_agent, "big-b");
        assert_eq!(decision.chosen_role, BrainRole::Big);
        assert_eq!(decision.strategy, "classifier");
        assert!((decision.confidence - 0.78).abs() < 1e-6);
        assert!(decision.rationale.contains("stub stub-1"));
        assert!(decision.rationale.contains("p=0.78"));
        assert_eq!(decision.router_tokens, None);
        assert_eq!(engine.strategy_name(), "classifier");
    }

    #[tokio::test]
    async fn provider_failure_degrades_to_deterministic_never_errors() {
        for behavior in [
            Behavior::Error,
            Behavior::WrongShape,
            Behavior::OutOfRoster,
            Behavior::EmptyAnswers,
        ] {
            let engine = router(behavior);
            let decision = engine.route(&request()).await.unwrap();
            assert_eq!(
                decision.strategy, "deterministic",
                "every provider failure lands on the heuristic floor"
            );
            assert!(
                request()
                    .available_brains
                    .iter()
                    .any(|brain| brain.name == decision.chosen_agent),
                "the fallback still answers with a real candidate"
            );
        }
    }

    #[tokio::test]
    async fn an_empty_roster_errors_instead_of_panicking() {
        // A cohort naming only unknown brains resolves to zero candidates.
        // The deterministic floor's guard must produce an error the caller
        // surfaces — release builds abort on the index panic this replaces.
        let engine = router(Behavior::Error);
        let mut req = request();
        req.available_brains = Vec::new();
        let result = engine.route(&req).await;
        assert!(result.is_err(), "empty roster is unroutable, not a choice");
    }

    #[test]
    fn question_carries_roster_context_and_ordered_options() {
        let engine = router(Behavior::Choice {
            index: 0,
            probability: 1.0,
        });
        let mut req = request();
        req.has_attachments = true;
        req.session_context = Some("long thread here".to_string());
        let Question::Choice { prompt, options } = engine.question(&req) else {
            panic!("routing question is a Choice");
        };
        // Options are the candidate names in request order — the index map.
        assert_eq!(options, vec!["small-a", "big-b", "small-c"]);
        // The prompt carries every routing signal the prompt engine gets.
        assert!(prompt.contains("- small-a: small brain using model small-a-model"));
        assert!(prompt.contains("- big-b: big brain using model big-b-model"));
        assert!(prompt.contains("Recent conversation so far:"));
        assert!(prompt.contains("file attachments"));
        assert!(prompt.contains("Choose exactly ONE"));
    }
}
