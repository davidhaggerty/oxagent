//! Canonical feature-flag list and the generated `FeatureFlags` set.
//!
//! The `[features]` config section is generated from the single list below:
//! **adding a feature flag is one entry here plus one gate check where the
//! feature is wired** (the gate-point map lives in `docs/feature-flags.md`).
//!
//! A flag lives here only when the feature has **no section home** of its
//! own. Everything else is a single toggle in its own config section
//! (`[consult] enabled`, `[agent.loop] auto_lint`, `[swarm] enabled`, …) —
//! the former double-gate (`[features] X` AND `[section] enabled`) collapsed
//! in the simplification pass: two knobs for one off-switch was config
//! clutter and a support burden ("I disabled it, why is the tool still
//! registered?" — because the wrong one was flipped).

use serde::{Deserialize, Serialize};

/// Defines the canonical feature-flag list as `name = default;` entries and
/// generates the `FeatureFlags` struct (serde + `Default`) plus a const `ALL`
/// introspection table `(toml key, default, current-value accessor)` used by
/// tests and any future UI surface.
macro_rules! feature_flags {
    ($($(#[$doc:meta])* $name:ident = $default:expr;)*) => {
        /// Resolved `[features]` set. An absent section yields all defaults
        /// (today's behavior); unknown keys are rejected, like the rest of
        /// the config.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct FeatureFlags {
            $( $(#[$doc])* pub $name: bool, )*
        }

        impl Default for FeatureFlags {
            fn default() -> Self {
                Self { $($name: $default,)* }
            }
        }

        impl FeatureFlags {
            /// Introspection table: `(toml key, default, current-value accessor)`.
            /// Iterating it with [`FeatureFlags::default`] verifies that the
            /// listed defaults and the struct defaults can never drift.
            pub const ALL: &'static [(&'static str, bool, fn(&FeatureFlags) -> bool)] = &[
                $((stringify!($name), $default, |f: &FeatureFlags| f.$name)),*
            ];

            /// Resolve a flag by TOML key. `None` for unknown keys (which
            /// serde rejects at parse time anyway).
            pub fn get(&self, key: &str) -> Option<bool> {
                match key {
                    $(stringify!($name) => Some(self.$name),)*
                    _ => None,
                }
            }
        }
    };
}

feature_flags! {
    /// Slash commands — `/help /goal /plan /status /compact /clear /undo /diff /init /model /skill /stats /consult /feedback /benchmark-mode /auto-pick-model-for-turn`.
    slash_commands = true;
    /// Session usage stats — `/stats`, `GET /sessions/:id/stats`, `sessions stats`.
    session_stats = true;
    /// Agent Skills — bundled + user + workspace skill discovery, the
    /// `skill_load` tool, keyword `triggers` injection, and the `/skill` slash
    /// command. The keyword-injection path additionally
    /// honors `[agent.loop] trigger_skills`.
    skills = true;
    /// `question` — ask the operator a clarifying question and block on the
    /// answer, routed through the same approval broker as shell/plan.
    question = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_preserve_current_behavior() {
        let flags = FeatureFlags::default();
        // Every remaining flag defaults on.
        assert!(flags.slash_commands);
        assert!(flags.session_stats);
        assert!(flags.skills);
        assert!(flags.question);
    }

    #[test]
    fn all_table_agrees_with_defaults() {
        for (key, default, accessor) in FeatureFlags::ALL {
            assert_eq!(
                accessor(&FeatureFlags::default()),
                *default,
                "default drift for flag `{key}`: struct default and ALL table disagree"
            );
        }
    }

    #[test]
    fn get_resolves_by_key() {
        let flags = FeatureFlags {
            skills: false,
            ..FeatureFlags::default()
        };
        assert_eq!(flags.get("skills"), Some(false));
        assert_eq!(flags.get("slash_commands"), Some(true));
        // A retired double-gate key must resolve to None — there is one knob
        // per feature now, living in its own config section.
        assert_eq!(flags.get("swarm"), None);
        assert_eq!(flags.get("consult"), None);
        assert_eq!(flags.get("mcp"), None);
        assert_eq!(flags.get("bogus"), None);
    }

    #[test]
    fn json_round_trip_partial() {
        // A partial map fills missing flags from defaults.
        let parsed: FeatureFlags =
            serde_json::from_str(r#"{"skills": false, "question": true}"#).unwrap();
        assert!(!parsed.skills);
        assert!(parsed.question);
        assert!(parsed.slash_commands);
    }

    #[test]
    fn unknown_key_rejected() {
        let error = serde_json::from_str::<FeatureFlags>(r#"{"bogus": true}"#).unwrap_err();
        assert!(
            error.to_string().contains("bogus"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn serializes_full_set() {
        let serialized = serde_json::to_value(FeatureFlags::default()).unwrap();
        let object = serialized.as_object().unwrap();
        for (key, _, _) in FeatureFlags::ALL {
            assert!(object.contains_key(*key), "missing serialized flag `{key}`");
        }
    }
}
