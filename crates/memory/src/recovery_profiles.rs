//! Repository-owned recovery profile definitions.

use shared::recovery::RecoveryProfile;

pub const BUILTIN_RECOVERY_PROFILES_JSON: &str =
    include_str!("../../../prompts/recovery-profiles.json");

pub fn builtin_recovery_profiles() -> Result<Vec<RecoveryProfile>, serde_json::Error> {
    serde_json::from_str(BUILTIN_RECOVERY_PROFILES_JSON)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::recovery::{RecoveryEvent, RecoveryProfile};

    /// A provider-empty response must not cost a billed turn. The route's own
    /// context string says *"The provider returned an empty response"*, so the
    /// nudge teaches the model nothing — and measured over 14 days of sessions
    /// it re-fired within five iterations half the time, which is the retry
    /// ladder meeting the same broken provider twice, not a model ignoring a
    /// lesson. Its sibling — empty *after a tool result* — keeps its nudge:
    /// there the model did something and can do something else.
    #[test]
    fn provider_empty_response_never_bills_a_nudge() {
        for profile in builtin_recovery_profiles().expect("built-ins parse") {
            profile
                .validate()
                .unwrap_or_else(|error| panic!("profile {}: {error}", profile.id));
            let provider_empty = profile
                .route(RecoveryEvent::EmptyResponse)
                .unwrap_or_else(|| panic!("{} covers empty_response", profile.id));
            assert_eq!(
                provider_empty.remaining(1),
                0,
                "profile {} spends a nudge on a provider fault",
                profile.id
            );
            let after_tool = profile
                .route(RecoveryEvent::EmptyAfterTool)
                .unwrap_or_else(|| panic!("{} covers empty_after_tool", profile.id));
            assert_eq!(
                after_tool.remaining(1),
                2,
                "profile {} must keep its empty-after-tool nudge",
                profile.id
            );
        }
    }

    #[test]
    fn every_builtin_profile_validates() {
        let profiles: Vec<RecoveryProfile> = builtin_recovery_profiles().expect("built-ins parse");
        assert!(!profiles.is_empty());
        for profile in &profiles {
            profile
                .validate()
                .unwrap_or_else(|error| panic!("profile {}: {error}", profile.id));
        }
    }
}
