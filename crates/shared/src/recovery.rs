//! Configurable OxLoop recovery profiles.
//!
//! Recovery policy is deliberately separate from provider configuration. A
//! profile answers two questions for each bounded recovery event: which
//! repository-owned prompt asset should be injected, and whether the current
//! brain should act on it or ask Consult for a second opinion.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SESSION_RECOVERY_PROFILE_KEY: &str = "oxagent.recovery_profile";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryEvent {
    MalformedToolArguments,
    OutputGuard,
    RepeatedToolFailure,
    RepeatedToolSuccess,
    InspectionThrash,
    InspectionFinal,
    EmptyResponse,
    EmptyAfterTool,
    CompletionGate,
    BudgetReconcile,
    /// The goal verifier rejected the run's completion claim; the route's
    /// rendered prompt carries the verifier's `next_action` as the nudge.
    GoalVerification,
}

impl RecoveryEvent {
    pub const ALL: [Self; 11] = [
        Self::MalformedToolArguments,
        Self::OutputGuard,
        Self::RepeatedToolFailure,
        Self::RepeatedToolSuccess,
        Self::InspectionThrash,
        Self::InspectionFinal,
        Self::EmptyResponse,
        Self::EmptyAfterTool,
        Self::CompletionGate,
        Self::BudgetReconcile,
        Self::GoalVerification,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MalformedToolArguments => "malformed_tool_arguments",
            Self::OutputGuard => "output_guard",
            Self::RepeatedToolFailure => "repeated_tool_failure",
            Self::RepeatedToolSuccess => "repeated_tool_success",
            Self::InspectionThrash => "inspection_thrash",
            Self::InspectionFinal => "inspection_final",
            Self::EmptyResponse => "empty_response",
            Self::EmptyAfterTool => "empty_after_tool",
            Self::CompletionGate => "completion_gate",
            Self::BudgetReconcile => "budget_reconcile",
            Self::GoalVerification => "goal_verification",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryMode {
    Nudge,
    Consult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum ConsultTarget {
    /// Use the Consult broker's configured Big Brain.
    Default,
    /// Ask one exact configured provider profile.
    Agent(String),
    /// Ask any configured Big Brain, selected deterministically by the host.
    Role(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryRoute {
    pub mode: RecoveryMode,
    pub prompt_asset_id: String,
    #[serde(default)]
    pub consult_target: Option<ConsultTarget>,
    #[serde(default = "default_max_invocations")]
    pub max_invocations: u8,
    #[serde(default)]
    pub consult_max_iterations: Option<i64>,
}

const fn default_max_invocations() -> u8 {
    1
}

impl RecoveryRoute {
    /// How many firings this route still allows, counting `invocation`
    /// itself (0 means this invocation number is past the cap). The single
    /// authority for the cap arithmetic: the resolver consults this
    /// instead of comparing raw numbers at each call site, so the runner's
    /// counters and the profile's cap can never disagree silently.
    pub fn remaining(&self, invocation: u8) -> u8 {
        self.max_invocations
            .saturating_sub(invocation.saturating_sub(1))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryProfile {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    pub routes: BTreeMap<RecoveryEvent, RecoveryRoute>,
    #[serde(default)]
    pub built_in: bool,
    #[serde(default)]
    pub source_path: Option<String>,
}

impl RecoveryProfile {
    pub fn route(&self, event: RecoveryEvent) -> Option<&RecoveryRoute> {
        self.routes.get(&event)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("recovery profile id cannot be empty".to_string());
        }
        for event in RecoveryEvent::ALL {
            let Some(route) = self.routes.get(&event) else {
                return Err(format!(
                    "profile '{}' is missing route '{}'",
                    self.id,
                    event.as_str()
                ));
            };
            if route.prompt_asset_id.trim().is_empty() {
                return Err(format!(
                    "profile '{}' route '{}' has no prompt asset",
                    self.id,
                    event.as_str()
                ));
            }
            if route.max_invocations == 0 {
                // A zero cap is the explicit "this route never fires" setting:
                // the event still has to name a prompt asset (the editor
                // demands full coverage, so a profile can be authored without
                // a blank), but the runner takes the cap-spent path on the
                // first firing and records it as
                // `oxloop.<event>.skipped_cap` rather than injecting a nudge.
                // It exists for the events whose cause is not the model — an
                // empty response the *provider* produced teaches the model
                // nothing, and the held turn would be a billed turn spent
                // saying so.
                continue;
            }
            if route.mode == RecoveryMode::Nudge && route.consult_target.is_some() {
                return Err(format!(
                    "profile '{}' route '{}' cannot set consult_target for a nudge",
                    self.id,
                    event.as_str()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod route_cap_tests {
    use super::*;

    fn capped_route(max_invocations: u8) -> RecoveryRoute {
        RecoveryRoute {
            mode: RecoveryMode::Nudge,
            prompt_asset_id: "runtime/test".to_string(),
            consult_target: None,
            max_invocations,
            consult_max_iterations: None,
        }
    }

    #[test]
    fn remaining_counts_the_current_invocation_inclusive() {
        let route = capped_route(2);
        // Firings 1 and 2 are allowed; 3 is past the cap — the skip is
        // the visible form of an `invocation > max` compare.
        assert_eq!(route.remaining(1), 2);
        assert_eq!(route.remaining(2), 1);
        assert_eq!(route.remaining(3), 0);
        // A one-shot route allows exactly its single firing.
        let once = capped_route(1);
        assert_eq!(once.remaining(1), 1);
        assert_eq!(once.remaining(2), 0);
        // Defensive: invocation 0 saturates rather than underflowing.
        assert_eq!(route.remaining(0), 2);
    }

    /// A zero cap is legal and means "never fire". The provider-empty route
    /// uses it: the event's own reason is *"The provider returned an empty
    /// response"*, so the nudge teaches the model nothing while the held turn
    /// is billed. Measured over 14 days, that nudge re-fired within five
    /// iterations half the time — the retry ladder meeting the same broken
    /// provider twice, not the model ignoring a lesson.
    #[test]
    fn a_zero_cap_route_is_valid_and_spent_on_its_first_firing() {
        let route = capped_route(0);
        assert_eq!(
            route.remaining(1),
            0,
            "a zero-cap route must be spent on the first firing, so the runner \
             takes the observable skip path instead of injecting a nudge"
        );

        let profile = RecoveryProfile {
            id: "test".to_string(),
            display_name: "test".to_string(),
            description: String::new(),
            routes: RecoveryEvent::ALL
                .iter()
                .map(|event| (*event, capped_route(0)))
                .collect(),
            built_in: false,
            source_path: None,
        };
        assert!(
            profile.validate().is_ok(),
            "a zero cap must validate: {:?}",
            profile.validate().err()
        );
    }
}
