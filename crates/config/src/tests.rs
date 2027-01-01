use super::*;
use shared::command_policy::CommandWorkspaceAccess;

mod validation_ladder;

#[test]
fn test_default_config() {
    let config = Config::default();
    assert_eq!(config.gateway.port, 18789);
    assert_eq!(config.agent.max_iterations, 1234);
    assert_eq!(config.agent.loop_config.max_turns, 200);
    assert_eq!(
        config.agent.loop_config.max_turn_seconds,
        Some(1800),
        "the turn watchdog defaults to a 30-minute output-silence ceiling"
    );
    // Eight times the interactive turn budget: a goal's autonomous
    // allowance is an order of magnitude past a normal run's.
    assert_eq!(config.goal.max_iterations, 1600);
    assert!(
        !config.agent.compact_mode,
        "Tiny model mode is off by default"
    );
    assert!(config.agent.memory_path.is_absolute());
    assert!(config.agent.system_prompt_ids.is_empty());
    assert!(
        !config.multi_agent.agents["local"]
            .provider
            .experimental_text_tool_protocol
    );
    assert!(config.multi_agent.agents.contains_key("local"));
    assert!(config.tools.disabled.is_empty());
    assert!(config.tools.overrides.is_empty());
    assert_eq!(config.security.approval_policy, ApprovalPolicy::Prompt);
}

#[test]
fn default_temperature_is_one() {
    // The interactive default is 1.0 — vendor reasoning models publish eval
    // configs at temperature 1.0 and degrade under greedy decoding — and
    // every fresh config path lands there: the top-level AgentConfig
    // default, the built-in `local` multi-agent profile, and the gateway's
    // default_provider_agent (asserted in its own crate). Explicit operator
    // values (this file's 0.7 TOML fixtures, saved DB profiles) are data
    // and unaffected; the scored benchmark path defaults greedy by its own
    // recorded decision.
    let config = Config::default();
    assert_eq!(config.agent.temperature, 1.0);
    assert_eq!(config.multi_agent.agents["local"].provider.temperature, 1.0);
    assert_eq!(AgentConfig::default().temperature, 1.0);
    // The serde path too: an `[agent]` table that omits `temperature` must
    // read 1.0, not serde's `f32` fallback of 0.0. Without the field default
    // a partial config deserialized to 0.0, so the composer read
    // "default: 0" and generation ran greedy.
    let partial: AgentConfig = toml::from_str("model = \"m\"\nworkspace = \"/tmp/x\"\n").unwrap();
    assert_eq!(partial.temperature, 1.0);
}

#[test]
fn compaction_force_ratio_defaults_round_trips_and_validates() {
    // Default 0.9: the deterministic forced tier sits between the amber
    // (80%) and red (100%) meter tiers.
    let config = Config::default();
    assert_eq!(config.agent.loop_config.compaction_force_ratio, 0.9);

    // TOML round-trip: an explicit value parses; the serde default covers
    // an omitted key.
    let base = "max_turns = 15\ncompression_threshold = 0.5\nprotect_last_n = 20\n";
    let explicit: AgentLoopConfig =
        toml::from_str(&format!("{base}compaction_force_ratio = 0.75\n")).unwrap();
    assert_eq!(explicit.compaction_force_ratio, 0.75);
    let omitted: AgentLoopConfig = toml::from_str(base).unwrap();
    assert_eq!(omitted.compaction_force_ratio, 0.9);

    // Bounds: 0..=1 — 0 disables the tier, >1 is rejected.
    let mut config = Config::default();
    config.agent.workspace = std::env::temp_dir().join("force-ratio");
    config.agent.loop_config.compaction_force_ratio = 0.0;
    assert!(config.validate().is_ok());
    config.agent.loop_config.compaction_force_ratio = 1.5;
    assert!(config.validate().is_err());
}

#[test]
fn pier_config_validates_only_when_enabled() {
    use crate::{PierBenchmarkConfig, PierTargetConfig};
    // Disabled: always valid, whatever the paths say.
    let mut pier = PierBenchmarkConfig::default();
    assert!(pier.validate().is_ok());

    // Enabled with nothing set: every requirement names its field.
    pier.enabled = true;
    assert!(pier.validate().is_err());

    // Enabled with paths + a target: valid.
    pier.project = std::path::PathBuf::from("/pier");
    pier.dataset = std::path::PathBuf::from("/ds");
    pier.runs_dir = std::path::PathBuf::from("/runs");
    pier.targets.insert(
        "oxagent".to_string(),
        PierTargetConfig {
            model: "deepseek/deepseek-v4.1-flash".to_string(),
            args: vec!["--agent".to_string(), "mini-swe-agent".to_string()],
            env: Default::default(),
        },
    );
    assert!(pier.validate().is_ok());
    // Target ids surface as `pier:<name>` roster ids, sorted.
    pier.targets.insert(
        "mini_swe".to_string(),
        PierTargetConfig {
            model: "m".to_string(),
            args: vec!["--agent".to_string(), "mini-swe-agent".to_string()],
            env: Default::default(),
        },
    );
    assert_eq!(
        pier.target_ids(),
        vec!["pier:mini_swe".to_string(), "pier:oxagent".to_string()]
    );

    // A bad key ref shape is rejected only on the enabled path.
    let mut bad = pier.clone();
    bad.api_key_ref = Some("plain-secret".to_string());
    assert!(bad.validate().is_err());
    bad.enabled = false;
    assert!(bad.validate().is_ok());
}

#[test]
fn benchmark_control_defaults_on_and_round_trips() {
    use crate::BenchmarkControlConfig;
    // Default-armed (opt-out, like benchmark_query) — the section toggle
    // is the single switch (the features double-gate collapsed).
    let config = Config::default();
    assert!(config.benchmark_control.enabled);
    assert!(BenchmarkControlConfig::default().enabled);

    // An explicit section round-trips.
    let parsed: BenchmarkControlConfig = toml::from_str("enabled = false\n").unwrap();
    assert!(!parsed.enabled);

    // deny_unknown_fields: an unknown key is rejected.
    let error = toml::from_str::<BenchmarkControlConfig>("bogus = true\n")
        .expect_err("unknown key must be rejected");
    assert!(error.to_string().contains("bogus"));
}

#[test]
fn background_job_config_defaults_and_bounds() {
    // Defaults: master switch on, cap 4, kill-at 1800 s — a valid config.
    let mut config = Config::default();
    assert!(config.agent.loop_config.background_jobs);
    assert_eq!(config.agent.loop_config.background_job_cap, 4);
    assert_eq!(
        config.agent.loop_config.background_job_timeout_seconds,
        1_800
    );
    assert!(config.validate().is_ok());

    // Cap bounds [1, 16].
    config.agent.loop_config.background_job_cap = 0;
    assert!(config.validate().is_err());
    config.agent.loop_config.background_job_cap = 17;
    assert!(config.validate().is_err());

    // Kill-at bounds [1, 7200].
    config.agent.loop_config.background_job_cap = 4;
    config.agent.loop_config.background_job_timeout_seconds = 0;
    assert!(config.validate().is_err());
    config.agent.loop_config.background_job_timeout_seconds = 7_201;
    assert!(config.validate().is_err());
    config.agent.loop_config.background_job_timeout_seconds = 7_200;
    assert!(config.validate().is_ok());

    // The keys round-trip through TOML (deny_unknown_fields accepts them).
    let parsed: crate::AgentLoopConfig = toml::from_str(
        "background_jobs = false\nbackground_job_cap = 9\nbackground_job_timeout_seconds = 600\n",
    )
    .unwrap();
    assert!(!parsed.background_jobs);
    assert_eq!(parsed.background_job_cap, 9);
    assert_eq!(parsed.background_job_timeout_seconds, 600);
}

#[test]
fn full_access_sandbox_mode_requires_network_policy() {
    let mut config = Config::default();
    config.security.sandbox_mode = SandboxMode::FullAccess;
    config.security.network_policy.enabled = false;

    let error = config.validate().unwrap_err().to_string();
    assert!(error.contains("full-access"));
    assert!(error.contains("network_policy"));
}

/// A declared read root reaches the exec path as a canonical path, and a
/// blank entry is dropped. The operator writes a spelling (`/var/…`), the
/// kernel answers with another (`/private/var/…` on macOS), and every
/// consumer downstream compares canonical paths — so this resolution is the
/// layer that makes a declared root usable at all. Nothing else pins it.
#[cfg(unix)]
#[test]
fn resolved_sandbox_read_roots_canonicalize_the_declared_spelling() {
    let real = tempfile::tempdir().unwrap();
    let spelling_root = tempfile::tempdir().unwrap();
    let link = spelling_root.path().join("declared-root");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    let canonical = real.path().canonicalize().unwrap();

    let security = SecurityConfig {
        sandbox_read_roots: vec![
            link.to_string_lossy().into_owned(),
            canonical.to_string_lossy().into_owned(),
            "   ".to_string(),
        ],
        ..SecurityConfig::default()
    };

    let resolved = security.resolved_sandbox_read_roots();
    assert_eq!(
        resolved,
        vec![canonical.clone(), canonical],
        "both spellings resolve to the kernel path and the blank is dropped"
    );
    assert!(
        !resolved.iter().any(|root| root == &link),
        "a non-canonical spelling must not survive resolution"
    );
}

#[test]
fn shipped_oxagent_toml_parses_and_validates() {
    // The repo-root oxmark.toml is the canonical example config. It must
    // parse against the current schema AND pass validation; this guards the
    // shipped example against drifting from the schema.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("oxagent.toml");
    let shipped_workspace = PathBuf::from("/tmp/oxmark/workspace");
    let content = std::fs::read_to_string(&path).expect("shipped oxagent.toml must be readable");
    let config: Config = toml::from_str(&content)
        .expect("shipped oxagent.toml must parse against the current schema");
    assert_eq!(config.agent.workspace, shipped_workspace);
    #[cfg(windows)]
    let config = {
        let mut config = config;
        config.agent.workspace = std::env::temp_dir();
        config
    };
    config
        .validate()
        .expect("shipped oxagent.toml must validate against the current schema");
    // Spot-check a few fields that this change touched, so the example
    // stays aligned with the code defaults.
    assert_eq!(config.agent.loop_config.max_turns, 200);
    assert_eq!(config.swarm.default_workers, 3);
    assert_eq!(config.swarm.max_workers, 64);
}

#[test]
fn shipped_oxagent_toml_persona_example_names_a_shipped_voice() {
    // `[agent.loop] persona` is documented in the example as a COMMENTED line.
    // Persona files are operator state that never enters the repo, so the
    // example must name a voice every install already has (a bundled one) —
    // a personal name here would publish operator settings as documentation.
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let example = std::fs::read_to_string(repo.join("oxagent.toml"))
        .expect("shipped oxagent.toml must be readable");
    let mut bundled = Vec::new();
    for entry in std::fs::read_dir(repo.join("crates/agent/personas-bundled"))
        .expect("bundled personas directory must exist")
    {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
            bundled.push(stem.to_string());
        }
    }
    assert!(
        !bundled.is_empty(),
        "the bundled voice set must not be empty"
    );

    let mut documented = Vec::new();
    for line in example.lines() {
        if let Some(value) = line.trim().strip_prefix("# persona = ") {
            documented.push(value.trim().trim_matches('"').to_string());
        }
    }
    assert!(
        !documented.is_empty(),
        "the example must document `[agent.loop] persona`"
    );
    for name in documented {
        assert!(
            bundled.contains(&name),
            "oxagent.toml documents persona `{name}`; the example may only name a \
             bundled voice ({bundled:?}) because persona files are operator state"
        );
    }
}

#[tokio::test]
async fn retired_self_improvement_section_is_tolerated_on_load_without_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let content = format!(
        "{}\n[self_improvement]\nenabled = true\nauto_reflect = true\nmax_prompt_lessons = 6\n",
        minimal_valid_config_toml()
    );
    std::fs::write(&path, content.clone()).unwrap();

    // The retired section never breaks a boot, and tolerance does not
    // touch the file — the operator tidies with `config migrate`.
    let manager = ConfigManager::new(Some(&path)).await.unwrap();
    assert_eq!(manager.get().await.gateway.port, 18789);

    assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    assert!(!path.with_extension("toml.bak").exists());
}

#[test]
fn unknown_config_sections_still_fail_after_retired_section_migration() {
    let content = format!("{}\n[bogus]\nvalue = true\n", minimal_valid_config_toml());
    assert!(parse_config_content(&content, Path::new("/tmp/test-config.toml")).is_err());
}

#[tokio::test]
async fn retired_transport_keys_boot_and_migrate_without_becoming_a_wire() {
    // A config written before the messages transport retired: the retired wire
    // value, the retired thinking style and the now-unused loop switch. The
    // boot tolerates all three and validates the rest; the transport resolves
    // to `disabled` (which refuses use) and `config migrate` parks the retired
    // values under `[legacy]` without promoting any of them back to a wire.
    let mut document: toml_edit::DocumentMut = toml::to_string(&Config::default())
        .unwrap()
        .parse()
        .unwrap();
    document["agent"]["loop"]["cache_control_breakpoints"] = toml_edit::value(true);
    let provider = &mut document["multi_agent"]["agents"]["local"]["provider"];
    provider["api_mode"] = toml_edit::value("messages");
    provider["thinking_style"] = toml_edit::value("messages_budget");
    let content = document.to_string();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, &content).unwrap();
    let manager = ConfigManager::new(Some(&path)).await.unwrap();
    let config = manager.get().await;
    let live = &config.multi_agent.agents["local"].provider;
    assert_eq!(live.api_mode, llm_providers::ApiMode::Disabled);
    assert!(live.thinking_style.is_none());
    // Tolerance is read-only: the operator's file is exactly as it was.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), content);

    let receipt = crate::preflight::migrate_config(&path, false, false).unwrap();
    let mut changed = receipt.changed_keys.clone();
    changed.sort();
    assert_eq!(
        changed,
        [
            "agent.loop.cache_control_breakpoints",
            "multi_agent.agents.local.provider.api_mode",
            "multi_agent.agents.local.provider.thinking_style",
        ]
    );
    let migrated: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let live_provider = &migrated["multi_agent"]["agents"]["local"]["provider"];
    assert_eq!(live_provider["api_mode"].as_str(), Some("disabled"));
    assert!(live_provider.get("thinking_style").is_none());
    assert_eq!(
        migrated["legacy"]["agent.loop.cache_control_breakpoints"].as_bool(),
        Some(true)
    );
    assert_eq!(
        migrated["legacy"]["multi_agent.agents.local.provider.api_mode"].as_str(),
        Some("messages")
    );
    assert!(migrated["agent"]["loop"]
        .get("cache_control_breakpoints")
        .is_none());
}

#[test]
fn test_config_validation() {
    let mut config = Config::default();
    assert!(config.validate().is_ok());

    config.gateway.port = 0;
    assert!(config.validate().is_err());

    config = Config::default();
    config.agent.model = "".to_string();
    assert!(config.validate().is_err());

    config = Config::default();
    config.agent.temperature = 3.0;
    assert!(config.validate().is_err());

    config = Config::default();
    config.agent.memory_path = PathBuf::new();
    assert!(config.validate().is_err());

    config = Config::default();
    config.agent.memory_path = PathBuf::from("memory.json");
    assert!(config.validate().is_err());

    config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.provider.provider_type = Some(llm_providers::ProviderType::Cloud);
    local.provider.experimental_text_tool_protocol = true;
    assert!(config.validate().is_err());
}

#[test]
fn test_production_auth_enforcement() {
    // Token-less default config (binds to 127.0.0.1) validates: the
    // gateway generates a per-boot token at serve time.
    let config = Config::default();
    assert!(config.validate().is_ok());
    assert!(config.gateway.auth.token.is_none());

    // An explicitly empty token is still an error
    let mut config = Config::default();
    config.gateway.auth.token = Some(String::new());
    assert!(config.validate().is_err());

    // Binding to a public address without an explicit token fails — the
    // generated-token file handoff is loopback-only
    let mut config = Config::default();
    config.gateway.bind = "0.1.2.3".to_string();
    let err = config.validate().unwrap_err().to_string();
    assert!(
        err.contains("explicit") && err.contains("token"),
        "unexpected: {}",
        err
    );

    // Binding to a public address with a custom token passes
    let mut config = Config::default();
    config.gateway.bind = "0.1.2.3".to_string();
    config.gateway.auth.token = Some("my-secure-token".to_string());
    assert!(config.validate().is_ok());

    // 0.0.0.0 binds all interfaces, so token-less must be rejected
    let mut config = Config::default();
    config.gateway.bind = "0.0.0.0".to_string();
    assert!(config.validate().is_err());
}

#[test]
fn sentinel_token_is_normalized_to_generated() {
    // A config still carrying the retired default parses as token-less —
    // the gateway will generate a per-boot token instead.
    let mut doc: toml::Value =
        toml::from_str(&toml::to_string(&Config::default()).unwrap()).unwrap();
    let gateway = doc.get_mut("gateway").unwrap().as_table_mut().unwrap();
    gateway
        .entry("auth".to_string())
        .or_insert_with(|| toml::Value::Table(Default::default()))
        .as_table_mut()
        .unwrap()
        .insert(
            "token".to_string(),
            toml::Value::String("change-me-in-production".to_string()),
        );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, toml::to_string(&doc).unwrap()).unwrap();
    let config = Config::load_from_path(&path).unwrap();
    assert_eq!(config.gateway.auth.token, None);
}

#[test]
fn tokenless_config_serializes_without_token_line() {
    // save → reload round-trips token-less; the generated token never
    // lives in the file, so `None` must serialize to an omitted key.
    let mut config = Config::default();
    config.agent.memory_path = PathBuf::from("memory.db");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    config.save_to_path(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // No auth token line in the file.
    assert!(!content
        .lines()
        .any(|line| line.trim_start().starts_with("token =")));
    let reloaded = Config::load_from_path(&path).unwrap();
    assert_eq!(reloaded.gateway.auth.token, None);
}

#[test]
fn test_multi_agent_default_agent_must_exist() {
    let mut config = Config::default();
    config.multi_agent.default_agent = Some("missing".to_string());

    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("multi_agent.default_agent"));
}

/// Each validation branch not already covered elsewhere. Every mutation
/// starts from a valid Config::default() and flips exactly one field, so a
/// failure points unambiguously at the rule under test.
#[test]
fn validate_rejects_empty_gateway_bind() {
    let mut config = Config::default();
    config.gateway.bind = String::new();
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_empty_post_run_hook() {
    // Fail-loud: a configured-but-blank hook would silently disable
    // itself at the first run boundary.
    let mut config = Config::default();
    config.agent.loop_config.post_run_hook = Some("   ".to_string());
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("post_run_hook"), "{err}");
    // A real command validates fine.
    config.agent.loop_config.post_run_hook = Some("echo done".to_string());
    assert!(config.validate().is_ok());
}

#[test]
fn a_zero_turn_ceiling_validates_as_the_no_limit_opt_out() {
    // Zero is the operator's explicit "no turn limit" — not an invalid budget.
    // Both settings must accept and preserve that opt-out.
    let mut config = Config::default();
    config.agent.max_iterations = 0;
    config.agent.loop_config.max_turns = 0;
    assert!(
        config.validate().is_ok(),
        "a zero turn ceiling must validate: {:?}",
        config.validate().err()
    );
}

#[test]
fn extra_child_path_dirs_expand_home_and_require_absolute() {
    // F2 (e2e audit): per-user toolchain dirs (swiftly, cargo, mise) must
    // be expressible with a leading ~ and resolve to absolute paths;
    // relative entries fail loud at validation instead of silently
    // landing in a PATH the sandbox can't use.
    let mut config = Config::default();
    config.security.extra_child_path_dirs = vec!["~/.cargo/bin".to_string()];
    assert!(config.validate().is_ok());
    let resolved = config.security.resolved_extra_child_path_dirs();
    assert_eq!(resolved.len(), 1);
    assert!(resolved[0].is_absolute(), "{:?}", resolved[0]);
    assert!(resolved[0].ends_with(".cargo/bin"), "{:?}", resolved[0]);

    config.security.extra_child_path_dirs = vec!["relative/bin".to_string()];
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("extra_child_path_dirs"), "{err}");
    assert!(err.contains("relative/bin"), "{err}");
}

#[test]
fn extra_child_env_accepts_machine_facts_and_rejects_sandbox_owned_names() {
    // Machine-specific toolchain env is operator-declared config, not
    // agent discovery: a plain fact validates, and a value-bearing env
    // never widens sandbox filesystem access (the profile is unchanged).
    let mut config = Config::default();
    config.security.extra_child_env.insert(
        "DEVELOPER_DIR".to_string(),
        "/Applications/Xcode.app/Contents/Developer".to_string(),
    );
    assert!(config.validate().is_ok());

    for owned in ["PATH", "HOME", "USER", "OXAGENT_SANDBOX"] {
        let mut config = Config::default();
        config
            .security
            .extra_child_env
            .insert(owned.to_string(), "override".to_string());
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("owned by the sandbox builder"), "{err}");
        assert!(err.contains(owned), "{err}");
    }

    let mut config = Config::default();
    config
        .security
        .extra_child_env
        .insert(String::new(), "value".to_string());
    assert!(config.validate().is_err());
}

#[test]
fn loop_max_turn_seconds_rejects_zero_and_survives_a_toml_round_trip() {
    let mut config = Config::default();
    config.agent.loop_config.max_turn_seconds = Some(0);
    let err = config.validate().unwrap_err().to_string();
    assert!(
        err.contains("agent.loop.max_turn_seconds"),
        "zero must be rejected naming the key, got: {err}"
    );

    // The wire format is part of the operator's config file; lock it.
    config.agent.loop_config.max_turn_seconds = Some(2700);
    config.validate().unwrap();
    let toml_str = toml::to_string(&config).unwrap();
    assert!(toml_str.contains("max_turn_seconds"));
    let parsed: Config = toml::from_str(&toml_str).unwrap();
    assert_eq!(parsed.agent.loop_config.max_turn_seconds, Some(2700));
}

#[test]
fn checkpoint_retention_defaults_bounded_and_rejects_zero() {
    // Bounded by default — the shadow repo's growth path is closed out
    // of the box, not opt-in.
    assert_eq!(
        Config::default().agent.loop_config.checkpoint_retention,
        200
    );

    let mut config = Config::default();
    config.agent.loop_config.checkpoint_retention = 0;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("checkpoint_retention"), "{err}");
}

#[test]
fn spool_retention_defaults_bounded_and_rejects_zero() {
    // Bounded by default — the spool's growth path is closed out of the
    // box, not opt-in.
    assert_eq!(Config::default().agent.loop_config.spool_retention, 64);

    let mut config = Config::default();
    config.agent.loop_config.spool_retention = 0;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("spool_retention"), "{err}");
}

#[test]
fn receipt_retention_defaults_bounded_and_rejects_zero() {
    // Same contract as the spool: the flight-receipt growth path is
    // closed out of the box.
    assert_eq!(Config::default().agent.loop_config.receipt_retention, 100);

    let mut config = Config::default();
    config.agent.loop_config.receipt_retention = 0;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("receipt_retention"), "{err}");
}

#[test]
fn memory_retention_defaults_delete_only_what_the_operator_can_remake() {
    // The day scopes default to what a sweep may delete without destroying
    // something only the operator can recreate: pure run telemetry ages out,
    // stale backups age out (the newest always survives), while benchmark
    // scorecards and archived transcripts — expensive or impossible to
    // reproduce — stay until the operator opts in.
    let retention = Config::default().memory.retention;
    assert_eq!(retention.run_diagnostics_days, 30);
    assert_eq!(retention.goal_events_days, 30);
    assert_eq!(retention.backup_files_days, 90);
    assert_eq!(
        retention.benchmark_runs_days, 0,
        "benchmark history is never deleted by default"
    );
    assert_eq!(
        retention.archived_session_days, 0,
        "transcripts are never deleted by default"
    );
    assert_eq!(retention.sweep_interval_hours, 24);

    // A partial `[memory.retention]` section parses with the same defaults,
    // so an operator file that names one knob keeps the rest keep-forever.
    let parsed: crate::MemoryRetentionConfig =
        toml::from_str("run_diagnostics_days = 7\n").unwrap();
    assert_eq!(parsed.run_diagnostics_days, 7);
    assert_eq!(parsed.benchmark_runs_days, 0);
}

#[test]
fn wave_retention_defaults_bounded_and_rejects_zero() {
    // The durable wave-note trail (#758) is bounded out of the box: a
    // missing key parses (the serde default), the default is 100, and 0
    // (an empty window) is a validation error like the other retention
    // knobs.
    assert_eq!(Config::default().swarm.wave_retention, 100);
    // Omit wave_retention (and the defaulted child_channel) — the section
    // parses with the serde defaults rather than failing.
    let parsed: crate::SwarmConfig = toml::from_str(
        "enabled = true\ndefault_workers = 8\nmax_workers = 64\npreserve_worktrees = false\n",
    )
    .unwrap();
    assert_eq!(parsed.wave_retention, 100);
    assert!(parsed.child_channel);

    let mut config = Config::default();
    config.swarm.wave_retention = 0;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("wave_retention"), "{err}");
}

#[test]
fn validate_rejects_zero_inspection_budget_settings() {
    let mut config = Config::default();
    config.agent.loop_config.inspection_nudge_after = 0;
    assert!(config.validate().is_err());

    let mut config = Config::default();
    config.agent.loop_config.inspection_max_turns = Some(0);
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_compression_threshold_out_of_range() {
    // 0.0 is rejected (must be > 0.0)
    let mut config = Config::default();
    config.agent.loop_config.compression_threshold = 0.0;
    assert!(config.validate().is_err());

    // > 1.0 is rejected
    let mut config = Config::default();
    config.agent.loop_config.compression_threshold = 1.5;
    assert!(config.validate().is_err());

    // exactly 1.0 is the upper boundary and is valid
    let mut config = Config::default();
    config.agent.loop_config.compression_threshold = 1.0;
    assert!(config.validate().is_ok());
}

#[test]
fn validate_rejects_fallback_buffer_at_or_above_window() {
    // The default (None) is valid.
    assert!(Config::default().validate().is_ok());

    // A buffer below the window is valid.
    let mut config = Config::default();
    config.agent.loop_config.fallback_buffer_tokens = Some(8_000);
    assert!(config.validate().is_ok());

    // A buffer at/above the window would zero the effective window and is
    // rejected.
    let mut config = Config::default();
    config.agent.loop_config.fallback_buffer_tokens =
        Some(config.agent.loop_config.context_window_tokens);
    assert!(config.validate().is_err());

    let mut config = Config::default();
    config.agent.loop_config.fallback_buffer_tokens =
        Some(config.agent.loop_config.context_window_tokens + 10_000);
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_zero_context_window_tokens() {
    // 0 is rejected — the compaction budget would be 0 and every turn would
    // compress.
    let mut config = Config::default();
    config.agent.loop_config.context_window_tokens = 0;
    assert!(config.validate().is_err());

    // The default (32_000) and any positive value are valid.
    assert!(Config::default().validate().is_ok());
    config.agent.loop_config.context_window_tokens = 200_000;
    assert!(config.validate().is_ok());
}

#[test]
fn validate_rejects_zero_instruction_file_cap() {
    // 0 would compact every instruction file to empty, silently disabling
    // injection; the default (None) injects files whole.
    let mut config = Config::default();
    assert!(config
        .agent
        .loop_config
        .max_instruction_file_chars
        .is_none());
    assert!(config.validate().is_ok());

    config.agent.loop_config.max_instruction_file_chars = Some(0);
    assert!(config.validate().is_err());

    config.agent.loop_config.max_instruction_file_chars = Some(4_000);
    assert!(config.validate().is_ok());
}

#[test]
fn validate_rejects_temperature_lower_bound() {
    let mut config = Config::default();
    config.agent.temperature = -0.1;
    assert!(config.validate().is_err());
}

#[test]
fn validate_accepts_temperature_boundaries() {
    // 0.0 and 2.0 are the documented inclusive bounds.
    let mut config = Config::default();
    config.agent.temperature = 0.0;
    assert!(config.validate().is_ok());

    let mut config = Config::default();
    config.agent.temperature = 2.0;
    assert!(config.validate().is_ok());
}

#[test]
fn validate_rejects_relative_workspace() {
    let mut config = Config::default();
    config.agent.workspace = PathBuf::from("relative/path");
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_relative_projects_root() {
    // A relative projects root would resolve against the gateway's launch
    // directory — the ambient dependency the knob exists to remove.
    let mut config = Config::default();
    config.agent.projects_root = PathBuf::from("relative/projects");
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("projects_root"), "{err}");
}

#[test]
fn projects_root_default_follows_the_existing_convention() {
    let home = PathBuf::from("/home/operator");

    // The probe follows what the machine already has, not the list order.
    let root = schema::projects_root_under(&home, |candidate| candidate.ends_with("Code"));
    assert_eq!(root, home.join("Code"));

    // With several present, the most idiomatic name wins.
    let root = schema::projects_root_under(&home, |candidate| {
        candidate.ends_with("Developer") || candidate.ends_with("Projects")
    });
    assert_eq!(root, home.join("Developer"));

    // With none present the suggestion is still a concrete path to edit,
    // never an empty field.
    let root = schema::projects_root_under(&home, |_| false);
    assert_eq!(root, home.join("Developer"));
}

#[test]
fn cost_defaults_resolve_the_built_in_catalog() {
    let config = Config::default();
    // The section is absent by default; resolution falls through to the
    // shared list-price catalog.
    let pricing = config.cost.resolve("gpt-4.1").expect("catalog");
    assert_eq!(pricing.input_per_mtok, 2.0);
    assert_eq!(pricing.output_per_mtok, 8.0);
    // Unknown-to-both stays unknown — never a silent zero.
    assert!(config.cost.resolve("some-unlisted-model").is_none());
    assert!(config.cost.resolve("").is_none());
}

#[test]
fn cost_override_wins_over_the_catalog() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "gpt-5".to_string(),
        PriceOverride {
            input: 1.0,
            cached_input: Some(0.10),
            output: 5.0,
        },
    );
    let pricing = config.cost.resolve("gpt-5").expect("override");
    assert_eq!(pricing.input_per_mtok, 1.0);
    assert_eq!(pricing.output_per_mtok, 5.0);
    assert_eq!(pricing.cached_input_per_mtok, Some(0.10));
    // Other models still fall through to the catalog.
    let untouched = config.cost.resolve("gpt-4o").expect("catalog");
    assert_eq!(untouched.input_per_mtok, 2.5);
}

#[test]
fn cost_exact_override_key_beats_prefix_match() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "gpt".to_string(),
        PriceOverride {
            input: 9.0,
            cached_input: None,
            output: 9.0,
        },
    );
    config.cost.price_per_mtok.insert(
        "gpt-4.1".to_string(),
        PriceOverride {
            input: 2.0,
            cached_input: None,
            output: 8.0,
        },
    );
    let exact = config.cost.resolve("gpt-4.1").expect("exact");
    assert_eq!(exact.input_per_mtok, 2.0);
    // Case-insensitive and tail-segment aware, same rules as the catalog.
    assert_eq!(
        config
            .cost
            .resolve("GPT-4.1-LATEST")
            .map(|p| p.input_per_mtok),
        Some(2.0)
    );
    assert_eq!(
        config
            .cost
            .resolve("vendor/gpt-5")
            .map(|p| p.input_per_mtok),
        Some(9.0)
    );
}

#[test]
fn cost_pricing_is_case_insensitive_and_vendor_prefix_tolerant() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "GPT-4.1".to_string(),
        PriceOverride {
            input: 1.0,
            cached_input: None,
            output: 5.0,
        },
    );
    let pricing = config.cost.resolve("openai/GPT-4.1-LATEST").expect("tail");
    assert_eq!(pricing.input_per_mtok, 1.0);
}

#[test]
fn validate_rejects_negative_cost_price() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "gpt-4.1".to_string(),
        PriceOverride {
            input: -2.0,
            cached_input: None,
            output: 8.0,
        },
    );
    let error = config.validate().expect_err("negative input");
    assert!(error.to_string().contains("cost.price_per_mtok"));
}

#[test]
fn validate_rejects_negative_cached_price() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "gpt-4.1".to_string(),
        PriceOverride {
            input: 2.0,
            cached_input: Some(-0.5),
            output: 8.0,
        },
    );
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_empty_cost_model_key() {
    let mut config = Config::default();
    config.cost.price_per_mtok.insert(
        "   ".to_string(),
        PriceOverride {
            input: 1.0,
            cached_input: None,
            output: 1.0,
        },
    );
    assert!(config.validate().is_err());
}

#[test]
fn cost_section_round_trips_through_toml() {
    // Parsed as the section body itself (the `cost.` prefix belongs to the
    // parent Config's key, not this struct).
    let toml_text =
        "[price_per_mtok.\"my-model-v2\"]\ninput = 0.5\ncached_input = 0.05\noutput = 1.5\n";
    let parsed: crate::CostConfig = toml::from_str(toml_text).expect("parse");
    let pricing = parsed.resolve("my-model-v2").expect("override");
    assert_eq!(pricing.input_per_mtok, 0.5);
    assert_eq!(pricing.revision(), "p1:0.5:0.05:1.5");
    // Unknown fields inside [cost] are rejected (deny_unknown_fields).
    assert!(toml::from_str::<crate::CostConfig>("bogus = true\n").is_err());
}

#[test]
fn validate_rejects_empty_multi_agent_agents() {
    let mut config = Config::default();
    config.multi_agent.agents.clear();
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_agent_with_empty_name() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.name = "  ".to_string();
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_agent_with_empty_base_url() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.provider.base_url = "  ".to_string();
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_agent_with_empty_model() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.provider.model = "  ".to_string();
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_zero_agent_context_window_tokens() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.behavior.context_window_tokens = Some(0);
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_fallback_self_reference() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.provider.fallback_providers = vec!["local".to_string()];
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_fallback_to_undefined_agent() {
    let mut config = Config::default();
    let local = config.multi_agent.agents.get_mut("local").unwrap();
    local.provider.fallback_providers = vec!["ghost".to_string()];
    assert!(config.validate().is_err());
}

#[test]
fn validate_rejects_empty_approved_command_prefix() {
    let mut config = Config::default();
    config.security.approved_command_prefixes = vec!["git".to_string(), "  ".to_string()];
    assert!(config.validate().is_err());
}

#[test]
fn swarm_default_workers_below_two_is_rejected() {
    let mut config = Config::default();
    config.swarm.default_workers = 1;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.default_workers"), "unexpected: {}", err);
}

#[test]
fn swarm_default_workers_above_max_workers_is_rejected() {
    let mut config = Config::default();
    config.swarm.default_workers = 10;
    config.swarm.max_workers = 8;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.default_workers"), "unexpected: {}", err);
}

#[test]
fn swarm_max_workers_accepts_2048_and_rejects_more() {
    let mut config = Config::default();
    config.swarm.max_workers = 2048;
    config.validate().unwrap();
    config.swarm.max_workers = 2049;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.max_workers"), "unexpected: {}", err);
}

#[test]
fn swarm_config_serializes_new_field_names() {
    // The wire format is part of the operator's config file; lock it.
    let toml_str = toml::to_string(&Config::default().swarm).unwrap();
    assert!(toml_str.contains("default_workers"));
    assert!(toml_str.contains("max_workers"));
    assert!(toml_str.contains("default_approval_policy"));
    assert!(toml_str.contains("preserve_worktrees"));
    // Old field names must NOT appear.
    assert!(!toml_str.contains("max_concurrency"));
    assert!(!toml_str.contains("total_agent_multiplier"));
    assert!(!toml_str.contains("max_depth"));
    assert!(!toml_str.contains("\nsize"));
}

#[test]
fn swarm_child_iteration_cap_inherits_the_parent_by_default() {
    let parsed: Config =
        toml::from_str(&format!("{}\n\n[swarm]\n", minimal_valid_config_toml())).unwrap();
    assert_eq!(Config::default().swarm.max_iterations, None);
    assert_eq!(parsed.swarm.max_iterations, None);
}

#[test]
fn swarm_max_waves_defaults_to_64_and_rejects_zero() {
    let config = Config::default();
    assert_eq!(config.swarm.max_waves, 64);
    assert!(config.validate().is_ok());

    // A config that omits the key gets the default.
    let parsed: Config =
        toml::from_str(&format!("{}\n\n[swarm]\n", minimal_valid_config_toml())).unwrap();
    assert_eq!(parsed.swarm.max_waves, 64);

    // Zero is rejected — the budget must be a real ceiling.
    let mut config = Config::default();
    config.swarm.max_waves = 0;
    assert!(config.validate().is_err());
}

#[test]
fn swarm_flow_control_defaults_round_trip_and_reject_zero_timings() {
    // F-SWARM-02: AIMD flow control defaults — Kimi's "+1 slot per 3 quiet
    // minutes" (180 s), a 30 s shrink throttle, and up to 2 requeues of a
    // rate-limited child.
    let config = Config::default();
    assert_eq!(config.swarm.flow_shrink_cooldown_ms, 30_000);
    assert_eq!(config.swarm.flow_quiet_grow_ms, 180_000);
    assert_eq!(config.swarm.flow_max_requeues, 2);
    assert!(config.validate().is_ok());

    // A config that omits the keys gets the defaults; explicit values
    // round-trip (max_requeues = 0 disables requeue and stays valid).
    let parsed: Config =
        toml::from_str(&format!("{}\n\n[swarm]\n", minimal_valid_config_toml())).unwrap();
    assert_eq!(parsed.swarm.flow_quiet_grow_ms, 180_000);
    let parsed: Config = toml::from_str(&format!(
        "{}\n\n[swarm]\nflow_shrink_cooldown_ms = 5000\nflow_quiet_grow_ms = 60000\n\
         flow_max_requeues = 0\n",
        minimal_valid_config_toml()
    ))
    .unwrap();
    assert_eq!(parsed.swarm.flow_shrink_cooldown_ms, 5000);
    assert_eq!(parsed.swarm.flow_quiet_grow_ms, 60_000);
    assert_eq!(parsed.swarm.flow_max_requeues, 0);
    assert!(parsed.validate().is_ok());

    // Zero timings are rejected — a zero cadence would spin the controller.
    for (field, label) in [
        ("shrink", "swarm.flow_shrink_cooldown_ms"),
        ("quiet", "swarm.flow_quiet_grow_ms"),
    ] {
        let mut config = Config::default();
        match field {
            "shrink" => config.swarm.flow_shrink_cooldown_ms = 0,
            _ => config.swarm.flow_quiet_grow_ms = 0,
        }
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains(label), "unexpected: {}", err);
    }
}

#[test]
fn swarm_child_cap_of_zero_is_rejected() {
    let mut config = Config::default();
    config.swarm.max_iterations = Some(0);
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.max_iterations"), "unexpected: {err}");
}

#[test]
fn swarm_default_approval_policy_defaults_to_workspace() {
    assert_eq!(
        Config::default().swarm.default_approval_policy,
        crate::ApprovalPolicy::Workspace
    );
}

#[test]
fn consult_defaults_are_disabled_and_read_only() {
    let c = Config::default().consult;
    assert!(!c.enabled, "consult should default to disabled (opt-in)");
    assert_eq!(c.big_brain_access, crate::ConsultAccess::ReadOnly);
    assert!(c.big_brain_profile.is_none());
    // Bounded-by-default: every consult cap ships a safe default —
    // far above live-observed needs, so normal consults never bind.
    assert_eq!(c.max_iterations, Some(24));
    assert_eq!(c.max_per_turn, Some(8));
    assert_eq!(c.max_turn_seconds, Some(600));
}

#[test]
fn consult_config_serializes_field_names() {
    // The wire format is part of the operator's config file; lock it.
    let toml_str = toml::to_string(&Config::default().consult).unwrap();
    assert!(toml_str.contains("enabled"));
    assert!(toml_str.contains("big_brain_access"));
    // The bounded defaults serialize (they're Some), so the caps are
    // visible in a written config; only true Nones are skipped.
    assert!(toml_str.contains("max_iterations"));
    assert!(toml_str.contains("max_per_turn"));
    assert!(toml_str.contains("max_turn_seconds"));
    assert!(!toml_str.contains("big_brain_profile"));
}

#[test]
fn consult_access_serde_round_trip() {
    assert_eq!(
        serde_json::to_string(&crate::ConsultAccess::ReadOnly).unwrap(),
        "\"read_only\""
    );
    assert_eq!(
        serde_json::to_string(&crate::ConsultAccess::WorkspaceWrite).unwrap(),
        "\"workspace_write\""
    );
    assert_eq!(
        serde_json::from_str::<crate::ConsultAccess>("\"workspace_write\"").unwrap(),
        crate::ConsultAccess::WorkspaceWrite
    );
}

#[test]
fn consult_big_brain_profile_round_trips() {
    let config: crate::ConsultConfig = toml::from_str(
        "enabled = true\nbig_brain_access = \"read_only\"\nbig_brain_profile = \"glm_5_2\"",
    )
    .unwrap();
    assert_eq!(config.big_brain_profile.as_deref(), Some("glm_5_2"));
}

#[test]
fn consult_max_iterations_zero_is_rejected() {
    let mut config = Config::default();
    config.consult.max_iterations = Some(0);
    let err = config.validate().unwrap_err().to_string();
    assert!(
        err.contains("consult.max_iterations"),
        "unexpected: {}",
        err
    );
}

#[test]
fn consult_max_iterations_positive_is_accepted() {
    let mut config = Config::default();
    config.consult.max_iterations = Some(5);
    assert!(config.validate().is_ok());
}

/// A PRESENT-but-partial `[consult]` section must still get the bounded
/// defaults — `#[serde(default)]` alone fills omitted keys with
/// `Option::default()` = None, which would silently unbind the caps (the
/// live gate caught exactly this before the per-field defaults landed).
#[test]
fn consult_partial_section_keeps_bounded_defaults() {
    let consult: crate::ConsultConfig = toml::from_str("enabled = true\n").unwrap();
    assert_eq!(consult.max_iterations, Some(24));
    assert_eq!(consult.max_per_turn, Some(8));
    assert_eq!(consult.max_turn_seconds, Some(600));
}

/// An absent or partial `[consult]` section leaves the feature off; only an
/// explicit `enabled = true` arms it.
#[test]
fn consult_enabled_is_opt_in() {
    assert!(!Config::default().consult.enabled);
    let absent: Config = toml::from_str(&minimal_valid_config_toml()).expect("parse");
    assert!(!absent.consult.enabled);
    let partial: crate::ConsultConfig =
        toml::from_str("big_brain_access = \"read_only\"\n").unwrap();
    assert!(!partial.enabled);
}

/// Explicit values are still validated (> 0) regardless of the new
/// defaults.
#[test]
fn consult_max_turn_seconds_zero_is_rejected() {
    let mut config = Config::default();
    config.consult.max_turn_seconds = Some(0);
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("consult.max_turn_seconds"), "{err}");
}

#[test]
fn consult_max_per_turn_zero_is_rejected() {
    let mut config = Config::default();
    config.consult.max_per_turn = Some(0);
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("consult.max_per_turn"), "unexpected: {err}");
}

/// F-27: the allowlist knobs default to None (the built-in lists) and
/// accept explicit operator lists.
#[test]
fn consult_tool_allowlists_default_to_none() {
    assert!(Config::default().consult.big_brain_read_tools.is_none());
    assert!(Config::default().consult.big_brain_write_tools.is_none());
}

/// F-27: the one-level-only invariant is a load-time error in either
/// list.
#[test]
fn consult_allowlists_reject_recursion_tools() {
    for (field, tools) in [
        ("read", vec!["consult"]),
        ("read", vec!["swarm_spawn"]),
        ("write", vec!["swarm_apply"]),
        // The wave-board tool is part of the swarm surface a
        // consult Big Brain must never be granted.
        ("read", vec!["swarm_channel"]),
        ("write", vec!["swarm_channel"]),
    ] {
        let mut config = Config::default();
        let list = Some(tools.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        if field == "read" {
            config.consult.big_brain_read_tools = list;
        } else {
            config.consult.big_brain_write_tools = list;
        }
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("one level only"), "unexpected: {err}");
    }
}

/// F-27: the read-only boundary rejects workspace-mutation tools in the
/// read list.
#[test]
fn consult_read_allowlist_rejects_workspace_mutations() {
    for tool in ["edit", "write", "workspace_patch", "apply_patch"] {
        let mut config = Config::default();
        config.consult.big_brain_read_tools = Some(vec![tool.to_string()]);
        let err = config.validate().unwrap_err().to_string();
        assert!(
            err.contains("read-only consult boundary"),
            "{tool}: unexpected: {err}"
        );
    }
}

/// F-27: workspace_write may opt into the main mutation surface; the
/// write list accepts `edit`/`write` (validation passes).
#[test]
fn consult_write_allowlist_accepts_edit_and_write() {
    let mut config = Config::default();
    config.consult.big_brain_write_tools = Some(vec![
        "read".to_string(),
        "grep".to_string(),
        "edit".to_string(),
        "write".to_string(),
    ]);
    assert!(config.validate().is_ok());
}

#[test]
fn consult_deny_unknown_fields() {
    // A typo'd key under [consult] should fail at parse time, not silently
    // be ignored.
    let toml_str = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "x"

[agent]
model = "auto"
workspace = "/tmp"
memory_path = "memory.db"

[consult]
enabled = true
big_brain_access = "read_only"
bogus_field = 42
"#;
    let result = toml::from_str::<Config>(toml_str);
    assert!(
        result.is_err(),
        "expected deny_unknown_fields to reject bogus_field"
    );
}

/// Minimal TOML that parses + validates as a Config, with no feature
/// sections.
fn minimal_valid_config_toml() -> String {
    let workspace = std::env::temp_dir().to_string_lossy().into_owned();
    format!(
        r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "x"

[agent]
model = "auto"
workspace = '{workspace}'
memory_path = "memory.db"
max_iterations = 10
temperature = 0.7

[agent.loop]
max_turns = 12
compression_threshold = 0.4

[tools]
disabled = []

[security]
sandbox_mode = "non-main"
approval_policy = "prompt"
approved_command_prefixes = []
"#
    )
}

#[test]
fn oxagent_port_env_override_retargets_the_gateway_bind() {
    let mut config = Config::default();
    assert_eq!(config.gateway.port, 18_789);

    // Valid value wins over the file…
    apply_env_overrides_with(&mut config, Some("18790"));
    assert_eq!(config.gateway.port, 18_790);

    // …a malformed value warns and keeps the file value…
    apply_env_overrides_with(&mut config, Some("not-a-port"));
    assert_eq!(config.gateway.port, 18_790);

    // …and the unset case is a no-op.
    apply_env_overrides_with(&mut config, None);
    assert_eq!(config.gateway.port, 18_790);
}

#[test]
fn swarm_max_task_chars_below_floor_is_rejected() {
    let mut config = Config::default();
    config.swarm.max_task_chars = 199;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.max_task_chars"), "unexpected: {}", err);
}

#[test]
fn swarm_max_task_chars_above_ceiling_is_rejected() {
    let mut config = Config::default();
    config.swarm.max_task_chars = 100_001;
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("swarm.max_task_chars"), "unexpected: {}", err);
}

#[test]
fn swarm_max_task_chars_defaults_to_8000() {
    // A hard-coded 4000 rejected a real ~5.2k-char
    // contract; the raised default must be visible in the config defaults.
    let config = Config::default();
    assert_eq!(config.swarm.max_task_chars, 8000);
}

#[test]
fn additional_workspaces_rejects_relative_root_and_overcap_entries() {
    // Relative: the write jail compares canonical forms; a relative root
    // would resolve against whatever cwd the process happens to have.
    let err = normalize_additional_workspaces(&["relative/dir".to_string()], &[]).unwrap_err();
    assert!(err.to_string().contains("absolute"), "{err}");

    // Empty entry.
    let err = normalize_additional_workspaces(&["  ".to_string()], &[]).unwrap_err();
    assert!(err.to_string().contains("non-empty absolute"), "{err}");

    // The filesystem root would make the whole disk writable.
    let temp = std::env::temp_dir();
    let root = temp
        .ancestors()
        .last()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let err = normalize_additional_workspaces(&[root], &[]).unwrap_err();
    assert!(err.to_string().contains("filesystem root"), "{err}");

    // Traversal in the declared root.
    let traversal = temp.join("../etc").to_string_lossy().into_owned();
    let err = normalize_additional_workspaces(&[traversal], &[]).unwrap_err();
    assert!(err.to_string().contains("'.."), "{err}");

    // Over the cap.
    let entries: Vec<String> = (0..9)
        .map(|index| format!("/tmp/roots/root-{index}"))
        .collect();
    let err = normalize_additional_workspaces(&entries, &[]).unwrap_err();
    assert!(err.to_string().contains("at most 8"), "{err}");
}

#[test]
fn declared_roots_reject_missing_masks_below_resolved_ancestors() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("state");
    std::fs::create_dir(&parent).unwrap();
    #[cfg(unix)]
    let parent = {
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&parent, &alias).unwrap();
        alias
    };
    let mask = parent.join("not-created");
    let child = mask.join("cell").to_string_lossy().into_owned();
    let masks = [mask];
    for entry in [child, parent.to_string_lossy().into_owned()] {
        let entries = [entry];
        assert!(normalize_additional_workspaces(&entries, &masks).is_err());
        assert!(normalize_sandbox_read_roots(&entries, &masks).is_err());
    }
}

#[test]
fn additional_workspaces_rejects_entries_overlapping_masked_state() {
    let dir = tempfile::tempdir().unwrap();
    let masked = dir.path().join("operator-state");
    std::fs::create_dir_all(masked.join("inner")).unwrap();

    // The masked dir itself.
    let err = normalize_additional_workspaces(
        &[masked.to_string_lossy().to_string()],
        std::slice::from_ref(&masked),
    )
    .unwrap_err();
    assert!(err.to_string().contains("masked"), "{err}");

    // Inside the masked dir.
    let err = normalize_additional_workspaces(
        &[masked.join("inner").to_string_lossy().to_string()],
        std::slice::from_ref(&masked),
    )
    .unwrap_err();
    assert!(err.to_string().contains("masked"), "{err}");

    // Containing the masked dir — a root over the parent would reach the
    // credentials through it.
    let err = normalize_additional_workspaces(
        &[dir.path().to_string_lossy().to_string()],
        std::slice::from_ref(&masked),
    )
    .unwrap_err();
    assert!(err.to_string().contains("masked"), "{err}");
}

#[test]
fn additional_workspaces_dedupes_and_canonicalizes_best_effort() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real-root");
    std::fs::create_dir_all(&real).unwrap();

    // Same dir by two spellings (the canonical form is the resolved one)…
    let roots = normalize_additional_workspaces(
        &[
            real.to_string_lossy().to_string(),
            real.to_string_lossy().to_string(),
        ],
        &[],
    )
    .unwrap();
    assert_eq!(roots, vec![real.canonicalize().unwrap()]);

    // …a nonexistent root is kept as declared (best-effort canonicalize)…
    let missing = dir.path().join("not-yet-created");
    let roots =
        normalize_additional_workspaces(&[missing.to_string_lossy().to_string()], &[]).unwrap();
    assert_eq!(roots, vec![missing]);

    // …and exactly 8 entries pass the cap.
    let entries: Vec<String> = (0..8)
        .map(|index| {
            dir.path()
                .join(format!("root-{index}"))
                .to_string_lossy()
                .to_string()
        })
        .collect();
    assert_eq!(
        normalize_additional_workspaces(&entries, &[])
            .unwrap()
            .len(),
        8
    );
}

#[test]
fn validate_rejects_bad_additional_workspaces() {
    // Config::validate routes through the same normalizer with the host's
    // real masked-dir candidates: a relative entry fails validation without
    // depending on host layout.
    let mut config = Config::default();
    config.agent.additional_workspaces = vec!["not/absolute".to_string()];
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("additional_workspaces"), "{err}");

    config.agent.additional_workspaces = Vec::new();
    assert!(config.validate().is_ok());
}

#[test]
fn default_policy_covers_the_ios_toolchain_read_only_surface() {
    // The read-only probes and inspection verbs match ReadOnly rules (no
    // approval float), with the per-SDK probe rows exact enough that a bare
    // `--sdk` cannot carry toolchain execution under a read-only rule.
    let policy = default_operator_command_policy();
    for (args, note) in [
        (vec!["--show-sdk-path"], "bare SDK probe"),
        (
            vec!["--sdk", "iphonesimulator", "--show-sdk-path"],
            "per-SDK probe",
        ),
        (
            vec!["simctl", "list", "devices", "available"],
            "simctl list",
        ),
        (vec!["simctl", "status", "booted"], "simctl status"),
        (
            vec!["xctrace", "list", "devices"],
            "xctrace capability probe",
        ),
    ] {
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        let rule = policy
            .matching_rule("xcrun", &args)
            .unwrap_or_else(|| panic!("{note}: no rule matched"));
        assert_eq!(
            rule.workspace_access,
            CommandWorkspaceAccess::ReadOnly,
            "{note}"
        );
    }
    // A toolchain execution riding --sdk matches NO read-only rule (it would
    // fall through to the approval floater under `prompt`).
    let args: Vec<String> = ["--sdk", "iphonesimulator", "swiftc", "-typecheck"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert!(
        policy
            .matching_rule("xcrun", &args)
            .is_none_or(|rule| rule.workspace_access != CommandWorkspaceAccess::ReadOnly),
        "--sdk must not admit toolchain execution as read-only"
    );

    // xcodebuild: the read-only shapes stay float-free…
    let args: Vec<String> = ["-list", "-project", "App.xcodeproj"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(
        policy
            .matching_rule("xcodebuild", &args)
            .expect("-list matches")
            .workspace_access,
        CommandWorkspaceAccess::ReadOnly
    );
    // …and any build shape lands on the bare ReadWrite row.
    let args: Vec<String> = ["build", "-project", "App.xcodeproj"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(
        policy
            .matching_rule("xcodebuild", &args)
            .expect("bare xcodebuild rule matches builds")
            .workspace_access,
        CommandWorkspaceAccess::ReadWrite
    );

    // Simulator lifecycle and artifact capture float (ReadWrite) — never
    // auto-run, never hard-denied.
    for args in [
        vec![
            "simctl",
            "io",
            "booted",
            "screenshot",
            ".oxagent/artifacts/shot.png",
        ],
        vec!["simctl", "boot", "sim-uuid"],
        vec!["simctl", "install", "booted", "Build/Products/App.app"],
        vec!["simctl", "launch", "booted", "com.example.app"],
    ] {
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        let rule = policy
            .matching_rule("xcrun", &args)
            .unwrap_or_else(|| panic!("{args:?}: no rule matched"));
        assert_eq!(rule.workspace_access, CommandWorkspaceAccess::ReadWrite);
    }

    // Profiling: the capability probe is float-free in both spellings, and the
    // verbs that attach to a target float. `record`'s ceiling is deliberately
    // below the maximum — it is the backstop for the known Simulator hang,
    // where a recording that outlives its own `--time-limit` never returns.
    let args: Vec<String> = ["list", "templates"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(
        policy
            .matching_rule("xctrace", &args)
            .expect("bare xctrace list matches")
            .workspace_access,
        CommandWorkspaceAccess::ReadOnly
    );
    for args in [
        vec!["xctrace", "record", "--template", "Time Profiler"],
        vec!["xctrace", "export", "--input", "run.trace", "--toc"],
    ] {
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        let rule = policy
            .matching_rule("xcrun", &args)
            .unwrap_or_else(|| panic!("{args:?}: no rule matched"));
        assert_eq!(rule.workspace_access, CommandWorkspaceAccess::ReadWrite);
    }
    let args: Vec<String> = ["record", "--template", "Time Profiler"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let record = policy
        .matching_rule("xctrace", &args)
        .expect("bare xctrace record matches");
    assert_eq!(record.workspace_access, CommandWorkspaceAccess::ReadWrite);
    assert!(
        record.timeout_seconds < shared::command_policy::MAX_COMMAND_TIMEOUT_SECONDS,
        "a hung recording must not be able to outlive the command maximum"
    );
}

#[test]
fn default_policy_admits_git_and_node_version_probes() {
    // Session denials: `node --version` and
    // `git --version` are availability probes models reach for before real
    // work. The probe block carried the Debian-ism `nodejs` but not `node`
    // (the macOS binary name), and git had no probe row at all — every
    // probe cost a full denial round-trip. Probes are read-only
    // environment reads and belong on the float-free path.
    let policy = default_operator_command_policy();
    for executable in ["git", "node"] {
        let args: Vec<String> = vec!["--version".to_string()];
        let rule = policy
            .matching_rule(executable, &args)
            .unwrap_or_else(|| panic!("{executable} --version: no rule matched"));
        assert_eq!(
            rule.workspace_access,
            CommandWorkspaceAccess::ReadOnly,
            "{executable} --version must be a read-only probe"
        );
    }
}

#[test]
fn tool_output_pin_advisory_fires_only_for_small_pins_on_wide_windows() {
    use crate::tool_output_pin_advisory;
    use crate::{DEFAULT_MAX_TOOL_OUTPUT_CHARS, WIDE_CONTEXT_TOKENS};

    // A 2,000-char pin on an 800k-window model.
    assert!(tool_output_pin_advisory(2_000, 800_000).is_some());
    // The auto sentinel never warns — the agent crate scales it up instead.
    assert!(tool_output_pin_advisory(DEFAULT_MAX_TOOL_OUTPUT_CHARS, WIDE_CONTEXT_TOKENS).is_none());
    // Sound combinations stay silent.
    assert!(tool_output_pin_advisory(2_000, 128_000).is_none());
    assert!(tool_output_pin_advisory(16_000, 800_000).is_none());
    // The advisory is never a rejection: the offending config validates.
    let mut config = super::Config::default();
    config.agent.max_tool_output_chars = 2_000;
    config.agent.loop_config.context_window_tokens = 800_000;
    config.validate().expect("advisory, not a rejection");
}

#[test]
fn sandbox_read_roots_validate_like_write_roots() {
    use crate::normalize_sandbox_read_roots;

    let masked = tempfile::tempdir().unwrap();
    let masks = vec![masked.path().to_path_buf()];
    let inside_mask = masked.path().join("sdk").to_string_lossy().into_owned();

    // Absolute, non-masked entries canonicalize and dedup.
    let sdk = tempfile::tempdir().unwrap();
    let sdk_root = sdk.path().to_string_lossy().into_owned();
    let roots = normalize_sandbox_read_roots(std::slice::from_ref(&sdk_root), &masks)
        .expect("a plain absolute root validates");
    assert_eq!(roots.len(), 1);

    // Relative, parent-dot, and masked-overlapping entries are rejected with
    // the read-root label — the same rule set as additional workspaces.
    let relative = normalize_sandbox_read_roots(&["relative/path".into()], &masks)
        .unwrap_err()
        .to_string();
    assert!(
        relative.contains("security.sandbox_read_roots"),
        "{relative}"
    );

    let traversal = sdk.path().join("../sdk").to_string_lossy().into_owned();
    let dotted = normalize_sandbox_read_roots(&[traversal], &masks)
        .unwrap_err()
        .to_string();
    assert!(dotted.contains("cannot contain '..'"), "{dotted}");

    let overlap = normalize_sandbox_read_roots(&[inside_mask], &masks)
        .unwrap_err()
        .to_string();
    assert!(
        overlap.contains("security.sandbox_read_roots") && overlap.contains("masked"),
        "a read root can never cover credentials: {overlap}"
    );

    // The config surface: default is empty and validates; a declared root
    // rides SecurityConfig into the resolved accessor.
    let mut config = super::Config::default();
    assert!(config.security.sandbox_read_roots.is_empty());
    config.security.sandbox_read_roots = vec![sdk_root];
    config.validate().expect("a declared read root validates");
    assert_eq!(
        config.security.resolved_sandbox_read_roots().len(),
        1,
        "the accessor resolves the declared roots"
    );
}

// ─── [mcp] section ──────────────────────────────────────────────────────────

#[test]
fn mcp_disabled_by_default() {
    // MCP spawns external subprocesses at generation build, so it must
    // default off, unlike the swarm section.
    let config = Config::default();
    assert!(!config.mcp.enabled, "MCP must default to disabled");
    assert!(config.mcp.servers.is_empty());
}

#[test]
fn mcp_missing_section_is_valid_and_disabled() {
    let config: Config = toml::from_str(&minimal_valid_config_toml()).expect("parse");
    assert!(!config.mcp.enabled);
    assert!(config.validate().is_ok());
}

#[test]
fn mcp_stdio_server_round_trips_with_defaults() {
    let toml_str = format!(
        "{}\n[mcp]\nenabled = true\n\n[mcp.servers.repo_index]\ncommand = \"uv\"\nargs = [\"run\", \"--script\", \"{{{{workspace}}}}/.codex/repo_index_mcp.py\"]\n",
        minimal_valid_config_toml()
    );
    let config: Config = toml::from_str(&toml_str).expect("parse");
    assert!(config.validate().is_ok());
    let server = config
        .mcp
        .servers
        .get("repo_index")
        .expect("server present");
    assert!(server.enabled, "a defined server defaults to enabled");
    assert_eq!(server.kind, schema::McpTransportKind::Stdio);
    assert!(!server.mutation, "the default never weakens a policy");
    assert_eq!(server.timeout_seconds, None);
    assert_eq!(server.args.len(), 3);
}

#[test]
fn mcp_http_server_round_trips() {
    let toml_str = format!(
        "{}\n[mcp]\nenabled = true\nrequire_approval = \"all\"\n\n[mcp.servers.docs]\ntype = \"http\"\nurl = \"https://mcp.example.com/mcp\"\nheaders = {{ Authorization = \"Bearer t\" }}\n",
        minimal_valid_config_toml()
    );
    let config: Config = toml::from_str(&toml_str).expect("parse");
    assert!(config.validate().is_ok());
    let server = config.mcp.servers.get("docs").expect("server present");
    assert_eq!(server.kind, schema::McpTransportKind::Http);
    assert_eq!(config.mcp.require_approval, schema::McpApprovalMode::All);
}

#[test]
fn mcp_deny_unknown_fields() {
    let toml_str = format!(
        "{}\n[mcp]\nenabled = true\nbogus_field = 42\n",
        minimal_valid_config_toml()
    );
    assert!(
        toml::from_str::<Config>(&toml_str).is_err(),
        "expected deny_unknown_fields to reject bogus_field under [mcp]"
    );
    let server_toml = format!(
        "{}\n[mcp]\nenabled = true\n\n[mcp.servers.x]\ncommand = \"run\"\nbogus_field = 1\n",
        minimal_valid_config_toml()
    );
    assert!(
        toml::from_str::<Config>(&server_toml).is_err(),
        "expected deny_unknown_fields to reject bogus_field under a server"
    );
}

#[test]
fn mcp_validation_rejects_missing_command() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    config
        .mcp
        .servers
        .insert("broken".to_string(), schema::McpServerConfig::default());
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("requires a non-empty command"),
        "unexpected error: {error}"
    );
}

#[test]
fn mcp_validation_rejects_bad_server_name() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let server = schema::McpServerConfig {
        command: Some("run".to_string()),
        ..Default::default()
    };
    config.mcp.servers.insert("my server".to_string(), server);
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("must match [a-zA-Z0-9_-]+"),
        "unexpected error: {error}"
    );
}

#[test]
fn mcp_validation_rejects_http_without_url() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let server = schema::McpServerConfig {
        kind: schema::McpTransportKind::Http,
        ..Default::default()
    };
    config.mcp.servers.insert("remote".to_string(), server);
    let error = config.validate().unwrap_err().to_string();
    assert!(error.contains("http(s) url"), "unexpected error: {error}");
}

#[test]
fn mcp_validation_rejects_transport_mismatched_fields() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let server = schema::McpServerConfig {
        kind: schema::McpTransportKind::Http,
        url: Some("https://mcp.example.com/mcp".to_string()),
        command: Some("run".to_string()),
        ..Default::default()
    };
    config.mcp.servers.insert("mixed".to_string(), server);
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("only valid for type"),
        "unexpected error: {error}"
    );
}

#[test]
fn mcp_validation_rejects_bad_timeout() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let server = schema::McpServerConfig {
        command: Some("run".to_string()),
        timeout_seconds: Some(0),
        ..Default::default()
    };
    config.mcp.servers.insert("slow".to_string(), server);
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("timeout_seconds must be in 1..=600"),
        "unexpected error: {error}"
    );
}

#[test]
fn mcp_validation_rejects_owned_env_key() {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let server = schema::McpServerConfig {
        command: Some("run".to_string()),
        env: std::collections::BTreeMap::from([("HOME".to_string(), "/elsewhere".to_string())]),
        ..Default::default()
    };
    config.mcp.servers.insert("homed".to_string(), server);
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("owned by the child-environment builder"),
        "unexpected error: {error}"
    );
}

/// The removed master switch is tolerated on load (never breaks a boot),
/// and its registry entry — the text `config migrate` parks into the file —
/// names the replacement (B7: the per-provider flag is the single gate).
#[test]
fn leaked_markup_recovery_is_tolerated_and_the_registry_names_the_replacement() {
    let mut document: toml_edit::DocumentMut = toml::to_string(&Config::default())
        .unwrap()
        .parse()
        .unwrap();
    document["agent"]["loop"]["leaked_markup_recovery"] = toml_edit::value(true);
    let content = document.to_string();
    let config = parse_config_content(&content, Path::new("/tmp/test-config.toml"))
        .expect("the retired key is tolerated, not an error");
    assert!(config.validate().is_ok());
    let entry = crate::retired::RETIRED_CONFIG_KEYS
        .iter()
        .find(|key| key.path == ["agent", "loop", "leaked_markup_recovery"])
        .expect("registry carries the retired master switch");
    assert!(
        entry.note.contains("recover_leaked_tool_calls"),
        "{}",
        entry.note
    );
    assert!(entry.moves_to.is_none(), "no mechanical rename exists");
}

/// Image-turn tools are not a config-file knob any more: an old
/// `[agent] allow_tools_on_image_turns = false` is tolerated (warn + ignore,
/// never a boot failure) and cannot turn the surface off for a chat — the one
/// opt-out is a benchmark task's own persisted column.
#[test]
fn allow_tools_on_image_turns_is_tolerated_but_never_reads_false_from_toml() {
    let mut document: toml_edit::DocumentMut = toml::to_string(&Config::default())
        .unwrap()
        .parse()
        .unwrap();
    document["agent"]["allow_tools_on_image_turns"] = toml_edit::value(false);
    let content = document.to_string();
    let config = parse_config_content(&content, Path::new("/tmp/test-config.toml"))
        .expect("the retired key is tolerated, not an error");
    assert!(
        config.agent.allow_tools_on_image_turns,
        "a retired TOML value must never disable tools on image turns"
    );
    let entry = crate::retired::RETIRED_CONFIG_KEYS
        .iter()
        .find(|key| key.path == ["agent", "allow_tools_on_image_turns"])
        .expect("registry carries the retired image-turn key");
    assert!(entry.note.contains("benchmark"), "{}", entry.note);
    assert!(entry.moves_to.is_none(), "no mechanical rename exists");
}

#[test]
fn approval_policy_deserializes_the_bare_lowercase_names() {
    // The desktop's session-settings override stores the policy as a bare
    // lowercase string (shared's APPROVAL_POLICY_KEY); serde must map each
    // name onto its variant and back without translation — that mapping is
    // the contract the storage shape depends on.
    for (name, variant) in [
        ("prompt", ApprovalPolicy::Prompt),
        ("workspace", ApprovalPolicy::Workspace),
        ("unattended", ApprovalPolicy::Unattended),
    ] {
        let parsed: ApprovalPolicy = serde_json::from_value(serde_json::json!(name)).unwrap();
        assert_eq!(parsed, variant);
        assert_eq!(
            serde_json::to_value(variant).unwrap(),
            serde_json::json!(name)
        );
    }
}

#[test]
fn documented_loop_keys_exist_on_the_config() {
    // every `[agent.loop] <key>` the docs name must be a real key.
    // A doc row that outlives a rename is a false instruction — the operator
    // writes it, validation refuses it. Membership is the deserializer's own
    // verdict (`deny_unknown_fields`): an unknown key fails with "unknown
    // field", every other failure (type, variant, range) still proves the key
    // is accepted, so `Option`-`None` and `#[serde(skip)]` fields are covered
    // where a serialize-the-default table would silently miss them.
    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("the crate sits inside the workspace root");
    let docs = std::fs::read_to_string(workspace_root.join("docs/runtime-contracts.md"))
        .expect("docs/runtime-contracts.md is readable from the crate root");
    let documented = documented_loop_keys(&docs);
    assert!(
        documented.len() >= 10,
        "the doc scan found only {} loop keys — the scanner has drifted from the docs' style",
        documented.len()
    );
    let lower = |sentence: &str| sentence.to_ascii_lowercase();
    // Mentions that describe a field's lifecycle instead of an operator-set
    // key: a removed switch, a runtime-resolved path, a field the docs say
    // never comes from TOML. Everything else is a live-key claim.
    const LIFECYCLE_MARKERS: &[&str] =
        &["removed", "no longer", "never set from", "runtime-resolved"];
    let mut violations = Vec::new();
    for (key, sentence) in &documented {
        if accepts_loop_key(key) {
            continue;
        }
        let sentence = lower(sentence);
        if LIFECYCLE_MARKERS
            .iter()
            .any(|marker| sentence.contains(marker))
        {
            continue;
        }
        violations.push(key.clone());
    }
    assert!(
        violations.is_empty(),
        "docs/runtime-contracts.md names `[agent.loop] {}` as live keys that AgentLoopConfig no longer accepts",
        violations.join(", ")
    );
}

/// Whether the config's own deserializer accepts `key` inside `[agent.loop]`.
/// `deny_unknown_fields` makes "unknown field" the one unambiguous refusal;
/// a value that can't fit the field's type still proves the field exists.
fn accepts_loop_key(key: &str) -> bool {
    let document = format!("{key} = 1\n");
    match toml::from_str::<AgentLoopConfig>(&document) {
        Ok(_) => true,
        Err(error) => !error.to_string().contains("unknown field"),
    }
}

/// Every distinct snake_case key the docs write as `[agent.loop] <key>`
/// (either `` `[agent.loop] key` `` or `` `[agent.loop] key = ...` ``),
/// paired with the line it appears on so removal notes can be told apart
/// from live-key claims.
fn documented_loop_keys(docs: &str) -> Vec<(String, String)> {
    const MARKER: &str = "[agent.loop] ";
    let mut keys = std::collections::BTreeMap::new();
    let mut offset = 0;
    while let Some(at) = docs[offset..].find(MARKER) {
        let mark_at = offset + at;
        offset = mark_at + MARKER.len();
        let rest = &docs[offset..];
        let key: String = rest
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        let tail = &rest[key.len()..];
        let is_doc_row = tail.starts_with('`') || tail.starts_with(" = ");
        if key.len() < 3 || !is_doc_row {
            continue;
        }
        let line_start = docs[..mark_at].rfind('\n').map_or(0, |at| at + 1);
        let line_end = docs[mark_at..]
            .find('\n')
            .map_or(docs.len(), |at| mark_at + at);
        keys.insert(key, docs[line_start..line_end].to_string());
    }
    keys.into_iter().collect()
}

#[test]
fn gateway_recovers_from_the_rejected_provider_block_without_changing_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut config = Config::default();
    config.gateway.auth.token = Some("test-explicit-token".into());
    let good = config.save_to_path_with_bytes(&path).unwrap();
    let bad = [
        good.as_slice(),
        b"\n[multi_agent.agents.qwen4_35b_a3b_splash_big.settings]\n",
    ]
    .concat();
    std::fs::write(&path, &bad).unwrap();
    assert!(ConfigManager::load_gateway(Some(&path)).is_err());
    save_recovery_snapshot(&path, &good).unwrap();
    let recovered = ConfigManager::load_gateway(Some(&path)).unwrap();
    assert!(recovered.recovered);
    assert_eq!(recovered.config.gateway.bind, "127.0.0.1");
    assert!(recovered.config.gateway.auth.token.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), bad);
    assert!(Config::load_from_path(&path).is_err());
}
