//! The harness snapshot: the effective loop-shaping config a run executed
//! under, content-hashed so two runs can prove — by inequality — that a lever
//! differed. Paired ablation statistics are meaningless unless the arms are
//! known to have run different harnesses; this is where that proof lives.
//!
//! Built from the RUN's effective values (session override -> config), not
//! the config file alone: every `ABLATION_ARM_LEVERS` lever resolves per
//! session, so a benchmark arm riding `oxagent.loop_posture` (or
//! `oxagent.max_history_window`, `oxagent.system_prompt`, …) shows up here as
//! a different hash, exactly as the ablation contract needs.

use sha2::{Digest, Sha256};

use shared::types::SessionId;

use crate::types::{Agent, SessionOverrides};

/// One run's loop-shaping configuration. Field order is the canonical
/// serialization order — the hash covers `serde_json`'s output of this struct,
/// so every consumer derives JSON and hash from this one place.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HarnessEffectiveConfig {
    pub posture: config::Posture,
    pub planning_nudge: Option<bool>,
    pub completion_gate: Option<bool>,
    pub repeated_thrash_failure: Option<bool>,
    pub repeated_thrash_success: Option<bool>,
    pub post_approval_hold: Option<bool>,
    pub inspection_guard: Option<bool>,
    pub router_engine: String,
    pub compaction_strategy: String,
    pub compact_mode: bool,
    pub max_history_window: usize,
    pub max_tool_output_chars: usize,
    pub reasoning_replay_window: Option<usize>,
    pub send_reasoning_in_history: bool,
    pub system_prompt: Option<String>,
    pub stable_tool_surface: bool,
    pub cache_control_breakpoints: bool,
    pub auto_lint: bool,
    pub sandbox_mode: String,
    pub model: String,
}

impl HarnessEffectiveConfig {
    /// Effective values: every session-resolved lever arrives inside
    /// `overrides` (session override -> config, already cascaded); the rest
    /// are config-level levers.
    pub(crate) fn effective(config: &config::Config, overrides: &SessionOverrides) -> Self {
        let loop_config = &config.agent.loop_config;
        Self {
            posture: overrides.loop_posture,
            planning_nudge: loop_config.planning_nudge,
            completion_gate: loop_config.completion_gate,
            repeated_thrash_failure: loop_config.repeated_thrash_failure,
            repeated_thrash_success: loop_config.repeated_thrash_success,
            post_approval_hold: loop_config.post_approval_hold,
            inspection_guard: loop_config.inspection_guard,
            router_engine: format!("{:?}", config.brain_router.engine),
            compaction_strategy: format!("{:?}", config.agent.loop_config.compaction_strategy),
            compact_mode: overrides.compact_mode,
            max_history_window: overrides.max_history_window,
            max_tool_output_chars: overrides.max_tool_output_chars,
            reasoning_replay_window: overrides.reasoning_replay_window,
            send_reasoning_in_history: overrides.send_reasoning_in_history,
            system_prompt: overrides.system_prompt.clone(),
            stable_tool_surface: loop_config.stable_tool_surface,
            cache_control_breakpoints: loop_config.cache_control_breakpoints,
            auto_lint: config.agent.loop_config.auto_lint,
            sandbox_mode: format!("{:?}", config.security.sandbox_mode),
            model: config.agent.model.clone(),
        }
    }

    /// Canonical JSON + SHA-256 hex — one derivation, one truth.
    pub(crate) fn json_and_hash(&self) -> Result<(String, String), serde_json::Error> {
        let json = serde_json::to_string(self)?;
        let digest = Sha256::digest(json.as_bytes());
        let hash = digest.iter().fold(String::new(), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        });
        Ok((json, hash))
    }
}

impl Agent {
    /// Resolve this session's effective loop config, hash it, and record it
    /// in `harness_snapshots` (deduped by hash). Returns the snapshot row id
    /// the run row should carry.
    pub(crate) async fn stamp_harness_snapshot(
        &self,
        session_id: &SessionId,
    ) -> shared::error::Result<i64> {
        let overrides = self.session_overrides(session_id).await;
        let effective = HarnessEffectiveConfig::effective(&self.config, &overrides);
        let (json, hash) = effective.json_and_hash().map_err(|error| {
            shared::error::Error::Memory(format!("harness snapshot serialize: {error}"))
        })?;
        self.memory
            .upsert_harness_snapshot(
                hash,
                json,
                env!("CARGO_PKG_VERSION").to_string(),
                option_env!("OXAGENT_GIT_SHA").map(str::to_string),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_json_with(
        mutate: impl FnOnce(&mut config::Config, &mut SessionOverrides),
    ) -> String {
        let mut config = config::Config::default();
        let mut overrides = SessionOverrides::from_config(&config);
        mutate(&mut config, &mut overrides);
        let (json, _) = HarnessEffectiveConfig::effective(&config, &overrides)
            .json_and_hash()
            .unwrap();
        json
    }

    fn snapshot_hash_with(
        mutate: impl FnOnce(&mut config::Config, &mut SessionOverrides),
    ) -> String {
        let mut config = config::Config::default();
        let mut overrides = SessionOverrides::from_config(&config);
        mutate(&mut config, &mut overrides);
        let (_, hash) = HarnessEffectiveConfig::effective(&config, &overrides)
            .json_and_hash()
            .unwrap();
        hash
    }

    fn snapshot_hash(posture: config::Posture, completion_gate: Option<bool>) -> String {
        snapshot_hash_with(|config, overrides| {
            config.agent.loop_config.completion_gate = completion_gate;
            overrides.loop_posture = posture;
        })
    }

    #[test]
    fn identical_effective_config_hashes_identically() {
        // Two runs under the same levers must share a snapshot row.
        assert_eq!(
            snapshot_hash(config::Posture::Trusted, None),
            snapshot_hash(config::Posture::Trusted, None)
        );
    }

    #[test]
    fn a_posture_flip_changes_the_hash() {
        // The maiden ablation's independent variable must move the hash —
        // otherwise arms can't be proven to have run different harnesses.
        assert_ne!(
            snapshot_hash(config::Posture::Balanced, None),
            snapshot_hash(config::Posture::Trusted, None)
        );
    }

    #[test]
    fn a_gate_pin_flip_changes_the_hash() {
        assert_ne!(
            snapshot_hash(config::Posture::Balanced, Some(false)),
            snapshot_hash(config::Posture::Balanced, Some(true))
        );
    }

    #[test]
    fn every_session_resolved_ablation_lever_changes_the_hash() {
        // Each arm-adressable session lever must move the hash — an arm
        // whose lever silently hashed the same as baseline would make a
        // null result indistinguishable from a lever that never applied.
        type LeverCase = (
            &'static str,
            Box<dyn FnOnce(&mut config::Config, &mut SessionOverrides)>,
        );
        let cases: Vec<LeverCase> = vec![
            (
                "max_history_window",
                Box::new(|_, overrides: &mut SessionOverrides| {
                    overrides.max_history_window = 5;
                }),
            ),
            (
                "max_tool_output_chars",
                Box::new(|_, overrides: &mut SessionOverrides| {
                    overrides.max_tool_output_chars = 8_192;
                }),
            ),
            (
                "reasoning_replay_window",
                Box::new(|_, overrides: &mut SessionOverrides| {
                    overrides.reasoning_replay_window = Some(4);
                }),
            ),
            (
                "send_reasoning_in_history",
                Box::new(|_, overrides: &mut SessionOverrides| {
                    overrides.send_reasoning_in_history = false;
                }),
            ),
            (
                "system_prompt",
                Box::new(|_, overrides: &mut SessionOverrides| {
                    overrides.system_prompt = Some("scored cell prompt".to_string());
                }),
            ),
        ];
        let baseline = snapshot_hash_with(|_, _| {});
        for (name, mutate) in cases {
            assert_ne!(
                snapshot_hash_with(mutate),
                baseline,
                "lever {name} must change the harness hash"
            );
        }
    }

    #[test]
    fn json_carries_the_effective_values() {
        let json = snapshot_json_with(|config, overrides| {
            config.agent.loop_config.completion_gate = Some(false);
            overrides.loop_posture = config::Posture::Handholding;
            overrides.max_history_window = 12;
        });
        assert!(json.contains("\"posture\":\"handholding\""), "json: {json}");
        assert!(json.contains("\"completion_gate\":false"), "json: {json}");
        assert!(json.contains("\"max_history_window\":12"), "json: {json}");
    }
}
