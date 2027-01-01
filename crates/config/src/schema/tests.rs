#[test]
fn retired_bonjour_key_still_parses() {
    // The advertisement is gone, but the key has to keep parsing: gateway
    // configs are `deny_unknown_fields`, so dropping the field would make
    // every operator who ever set it fail to load. A stale `true` is accepted
    // and ignored — the gateway warns once at startup instead.
    assert!(!GatewayConfig::default().bonjour);
    let minimal: GatewayConfig =
        serde_json::from_str(r#"{"port": 18789, "bind": "127.0.0.1", "auth": {}}"#)
            .expect("minimal gateway config parses");
    assert!(!minimal.bonjour);
    let stale: GatewayConfig = serde_json::from_str(
        r#"{"port": 18789, "bind": "127.0.0.1", "auth": {}, "bonjour": true}"#,
    )
    .expect("a config carrying the retired key still loads");
    assert!(stale.bonjour);
}

#[test]
fn tls_section_parses_and_needs_its_own_port() {
    let parsed: GatewayConfig = serde_json::from_str(
        r#"{"port":18789,"bind":"127.0.0.1","auth":{},"tls":{"cert":"/tmp/c.pem","key":"/tmp/k.pem"}}"#,
    )
    .expect("a tls section parses");
    let tls = parsed.tls.as_ref().expect("tls is present");
    assert_eq!(tls.cert, std::path::PathBuf::from("/tmp/c.pem"));
    assert_eq!(tls.port, None, "an absent port means gateway port + 1");
    assert!(GatewayConfig::default().tls.is_none());

    let tls_dir = std::env::temp_dir();
    let cert = tls_dir.join("cert.pem");
    let key = tls_dir.join("key.pem");
    let mut config = crate::Config::default();
    config.gateway.tls = Some(crate::schema::TlsConfig {
        cert: cert.clone(),
        key: key.clone(),
        port: None,
    });
    assert!(config.validate().is_ok(), "a default TLS port is valid");

    // One port cannot speak both protocols, and the plain listener is what the
    // shell's health probe and IPC proxy dial.
    let plain_port = config.gateway.port;
    config.gateway.tls.as_mut().unwrap().port = Some(plain_port);
    assert!(config.validate().is_err(), "tls.port must differ from port");

    // A relative path would resolve against whatever directory launched us.
    config.gateway.tls = Some(crate::schema::TlsConfig {
        cert: std::path::PathBuf::from("cert.pem"),
        key,
        port: None,
    });
    assert!(config.validate().is_err(), "tls paths must be absolute");
}

#[test]
fn repo_index_defaults_on_and_parses_off() {
    // The operator's kill switch: the native repo-index family ships on the
    // wire for git-repo sessions, and `[agent.loop] repo_index = false` must
    // remove it. `deny_unknown_fields` means the key has to parse at all, so
    // both the default (serde + `Default` agree) and the explicit off are
    // pinned here.
    assert!(AgentLoopConfig::default().repo_index);
    let minimal = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
temperature = 0.8

[tools]
disabled = []

[security]
sandbox_mode = "non-main"
approval_policy = "prompt"
approved_command_prefixes = []
"#;
    let absent: Config = toml::from_str(minimal).expect("minimal config without repo_index parses");
    assert!(absent.agent.loop_config.repo_index);
    let off: Config = toml::from_str(&format!("{minimal}\n[agent.loop]\nrepo_index = false\n"))
        .expect("explicit repo_index = false parses");
    assert!(!off.agent.loop_config.repo_index);
}

#[test]
fn web_search_effective_backend_names_the_fallback() {
    // The honesty contract (F-08): a configured paid backend that is not
    // implemented must never be silently invisible — the effective
    // backend names the swap for logs, the tool description, and
    // /api/v1/info.
    assert_eq!(WebSearchConfig::default().effective_backend(), "duckduckgo");
    // The keyless Keenable kind serves itself — no key gate, no fallback note.
    assert_eq!(
        WebSearchConfig {
            provider: WebSearchProviderKind::Keenable,
            ..WebSearchConfig::default()
        }
        .effective_backend(),
        "keenable"
    );
    for kind in [
        WebSearchProviderKind::Tavily,
        WebSearchProviderKind::Brave,
        WebSearchProviderKind::Exa,
    ] {
        let cfg = WebSearchConfig {
            provider: kind,
            ..WebSearchConfig::default()
        };
        let note = cfg.effective_backend();
        assert!(note.contains("duckduckgo"), "{note}");
        assert!(note.contains("fallback"), "{note}");
        assert!(
            note.contains(&format!("{kind:?}").to_ascii_lowercase()),
            "{note}"
        );
    }
}

#[test]
fn web_search_effective_backend_names_provider_when_key_configured() {
    for (kind, name) in [
        (WebSearchProviderKind::Tavily, "tavily"),
        (WebSearchProviderKind::Brave, "brave"),
        (WebSearchProviderKind::Exa, "exa"),
    ] {
        let cfg = WebSearchConfig {
            provider: kind,
            api_key_ref: Some("env:TEST_WEB_SEARCH_KEY".to_string()),
            ..WebSearchConfig::default()
        };
        assert_eq!(cfg.effective_backend(), name);
    }
}

#[test]
fn web_search_keenable_parses_and_validates_without_a_key() {
    // Keenable is keyless: the wire spelling parses, and a config selecting
    // it with no api_key_ref passes `Config::validate()` clean — the
    // key-bearing warn must not fire for it.
    let parsed: WebSearchConfig = toml::from_str(
        r#"
enabled = true
provider = "keenable"
max_results = 8
"#,
    )
    .expect("provider = \"keenable\" parses");
    assert_eq!(parsed.provider, WebSearchProviderKind::Keenable);

    let config = Config {
        web_search: parsed,
        ..Config::default()
    };
    config
        .validate()
        .expect("a keyless Keenable config is valid without api_key_ref");
}

use super::*;

#[test]
fn an_agent_table_without_a_turn_ceiling_inherits_the_shipped_default() {
    // `max_iterations` was the one key on `[agent]` with no serde default, so a
    // hand-written config that omitted it failed to load outright. It now
    // inherits the SAME value a profile's `behavior` table inherits when it
    // omits the key — one meaning for "unset" across both config surfaces.
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
temperature = 0.8

[tools]
disabled = []

[security]
sandbox_mode = "non-main"
approval_policy = "prompt"
approved_command_prefixes = []
"#;
    let config: Config = toml::from_str(toml).unwrap();
    assert_eq!(
        config.agent.max_iterations,
        llm_providers::DEFAULT_MAX_ITERATIONS
    );
    assert_eq!(config.agent.max_iterations, 1234);
}

#[test]
fn test_config_deserialization() {
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
memory_path = "/tmp/oxmark/memory.db"
max_iterations = 10
temperature = 0.8

[agent.loop]
max_turns = 12
compression_threshold = 0.4
protect_last_n = 8

[tools]
disabled = []

[security]
sandbox_mode = "non-main"
approval_policy = "prompt"
approved_command_prefixes = []
"#;

    let config: Config = toml::from_str(toml).unwrap();
    assert_eq!(config.gateway.port, 18789);
    assert_eq!(config.agent.model, "auto");
    assert_eq!(
        config.agent.memory_path,
        PathBuf::from("/tmp/oxmark/memory.db")
    );
    assert!(
        !config.multi_agent.agents["local"]
            .provider
            .experimental_text_tool_protocol
    );
    assert_eq!(config.agent.loop_config.max_turns, 12);
    assert_eq!(config.agent.loop_config.inspection_nudge_after, 4);
    assert_eq!(config.agent.loop_config.inspection_max_turns, None);
    // compaction_strategy / compaction_resummary_delta are omitted in this
    // TOML, so they fall back to defaults (Llm, 8).
    assert_eq!(
        config.agent.loop_config.compaction_strategy,
        CompactionStrategy::Llm
    );
    assert_eq!(config.agent.loop_config.compaction_resummary_delta, 8);
    assert!(config.tools.disabled.is_empty());
    assert!(config.security.approved_command_prefixes.is_empty());
    assert!(config.multi_agent.agents.contains_key("local"));
}

#[test]
fn test_default_workspace_base_uses_repo_root() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let nested = repo.join("target/release");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&nested).unwrap();

    assert_eq!(workspace_base_dir(&nested), repo);
}

#[test]
fn test_llm_table_is_rejected() {
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
memory_path = "/tmp/oxmark/memory.db"
max_iterations = 10
temperature = 0.8

[llm]
base_url = "http://localhost:1234/v1"
timeout_seconds = 600
max_retries = 2

[tools]

[security]
sandbox_mode = "non-main"
"#;

    let error = toml::from_str::<Config>(toml).unwrap_err();
    assert!(error.to_string().contains("unknown field `llm`"));
}

#[test]
fn test_benchmark_concurrency_default_and_clamping() {
    // Default should be 1
    let default = GatewayRuntimeConfig::default();
    assert_eq!(default.benchmark_max_concurrency, 1);

    // Zero clamps up to 1
    let zero = GatewayRuntimeConfig {
        benchmark_max_concurrency: 0,
        ..Default::default()
    };
    assert_eq!(zero.effective().benchmark_max_concurrency, 1);

    // Excessive values clamp down to 8
    let huge = GatewayRuntimeConfig {
        benchmark_max_concurrency: 100,
        ..Default::default()
    };
    assert_eq!(
        huge.effective().benchmark_max_concurrency,
        GatewayRuntimeConfig::MAX_BENCHMARK_CONCURRENCY
    );

    // Valid values pass through
    let valid = GatewayRuntimeConfig {
        benchmark_max_concurrency: 4,
        ..Default::default()
    };
    assert_eq!(valid.effective().benchmark_max_concurrency, 4);
}

#[test]
fn test_benchmark_cell_concurrency_default_and_clamping() {
    // Sequential by default: fan-out is opt-in because it moves wall-clock
    // metrics, and a scorecard must be comparable to the ones before it.
    let default = GatewayRuntimeConfig::default();
    assert_eq!(default.benchmark_cell_concurrency, 1);

    let zero = GatewayRuntimeConfig {
        benchmark_cell_concurrency: 0,
        ..Default::default()
    };
    assert_eq!(zero.effective().benchmark_cell_concurrency, 1);

    // Beyond 4 the contention costs more than the fan-out wins.
    let huge = GatewayRuntimeConfig {
        benchmark_cell_concurrency: 64,
        ..Default::default()
    };
    assert_eq!(
        huge.effective().benchmark_cell_concurrency,
        GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY
    );

    let valid = GatewayRuntimeConfig {
        benchmark_cell_concurrency: 2,
        ..Default::default()
    };
    assert_eq!(valid.effective().benchmark_cell_concurrency, 2);
}

#[test]
fn test_benchmark_samples_default_and_clamping() {
    // Default is 1 — one verdict per cell
    let default = GatewayRuntimeConfig::default();
    assert_eq!(default.benchmark_default_samples, 1);

    // Zero clamps up to 1
    let zero = GatewayRuntimeConfig {
        benchmark_default_samples: 0,
        ..Default::default()
    };
    assert_eq!(zero.effective().benchmark_default_samples, 1);

    // Excessive values clamp down to 8
    let huge = GatewayRuntimeConfig {
        benchmark_default_samples: 100,
        ..Default::default()
    };
    assert_eq!(
        huge.effective().benchmark_default_samples,
        GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES
    );

    // Valid values pass through
    let valid = GatewayRuntimeConfig {
        benchmark_default_samples: 4,
        ..Default::default()
    };
    assert_eq!(valid.effective().benchmark_default_samples, 4);
}

#[test]
fn test_benchmark_samples_optional_in_toml() {
    // Existing configs without either benchmark field should still parse via
    // #[serde(default)] — samples default to 1 and concurrency to 1.
    let toml = r#"
background_refresh_seconds = 30
provider_health_refresh_seconds = 45
"#;
    let runtime: GatewayRuntimeConfig = toml::from_str(toml).unwrap();
    assert_eq!(runtime.benchmark_default_samples, 1);
    assert_eq!(runtime.benchmark_max_concurrency, 1);
}

#[test]
fn inbox_attempt_budget_widens_only_for_autonomous_sessions() {
    // The queue's retry budget: the configured base for an attended session,
    // multiplied for an autonomous one — nobody is watching an unattended
    // queue, so a provider flake must not park a message on the budget an
    // attended session uses. A multiplier of 1 disables the widening.
    let base = GatewayRuntimeConfig::default();
    assert_eq!(base.inbox_attempt_budget(false), 5);
    assert_eq!(base.inbox_attempt_budget(true), 20);

    let disabled = GatewayRuntimeConfig {
        inbox_autonomous_attempt_multiplier: 1,
        ..Default::default()
    };
    assert_eq!(disabled.inbox_attempt_budget(true), 5);

    // Both ends clamp, and the widened budget can never run away.
    let huge = GatewayRuntimeConfig {
        inbox_max_attempts: 1000,
        inbox_autonomous_attempt_multiplier: 1000,
        ..Default::default()
    };
    assert_eq!(
        huge.inbox_attempt_budget(true),
        GatewayRuntimeConfig::MAX_INBOX_ATTEMPTS
            * GatewayRuntimeConfig::MAX_INBOX_ATTEMPT_MULTIPLIER
    );
    let zero = GatewayRuntimeConfig {
        inbox_max_attempts: 0,
        inbox_autonomous_attempt_multiplier: 0,
        ..Default::default()
    };
    assert_eq!(zero.inbox_attempt_budget(false), 1);
    assert_eq!(zero.inbox_attempt_budget(true), 1);
}

#[test]
fn inbox_retry_knobs_default_and_clamp() {
    // A config written before these keys existed reads the documented defaults
    // through #[serde(default)].
    let runtime: GatewayRuntimeConfig = toml::from_str("background_refresh_seconds = 30").unwrap();
    assert_eq!(runtime.inbox_max_attempts, 5);
    assert_eq!(runtime.inbox_retry_backoff_seconds, 30);
    assert_eq!(runtime.inbox_autonomous_attempt_multiplier, 4);

    let clamped = GatewayRuntimeConfig {
        inbox_retry_backoff_seconds: 0,
        ..Default::default()
    }
    .effective();
    assert_eq!(
        clamped.inbox_retry_backoff_seconds,
        GatewayRuntimeConfig::MIN_INBOX_BACKOFF_SECONDS
    );
}

#[test]
fn test_compaction_strategy_defaults_to_llm() {
    // No compaction_strategy key -> default (Llm). Existing oxmark.toml
    // files pick up LLM summarization with no edit.
    let default = AgentLoopConfig::default();
    assert_eq!(default.compaction_strategy, CompactionStrategy::Llm);
    assert_eq!(default.compaction_resummary_delta, 8);
    assert_eq!(default.token_limit_scope, AutoCompactTokenLimitScope::Total);
}

#[test]
fn test_token_limit_scope_round_trips() {
    // BodyAfterPrefix parses from the snake_case TOML form and survives a
    // re-serialize.
    let toml = r#"
max_turns = 15
compression_threshold = 0.5
protect_last_n = 20
token_limit_scope = "body_after_prefix"
"#;
    let parsed: AgentLoopConfig = toml::from_str(toml).unwrap();
    assert_eq!(
        parsed.token_limit_scope,
        AutoCompactTokenLimitScope::BodyAfterPrefix
    );
    let reserialized = toml::to_string(&parsed).unwrap();
    let reparsed: AgentLoopConfig = toml::from_str(&reserialized).unwrap();
    assert_eq!(
        reparsed.token_limit_scope,
        AutoCompactTokenLimitScope::BodyAfterPrefix
    );
}

#[test]
fn test_compaction_strategy_preview_round_trips() {
    let toml = r#"
max_turns = 15
compression_threshold = 0.5
protect_last_n = 20
compaction_strategy = "preview"
compaction_resummary_delta = 4
"#;
    let parsed: AgentLoopConfig = toml::from_str(toml).unwrap();
    assert_eq!(parsed.compaction_strategy, CompactionStrategy::Preview);
    assert_eq!(parsed.compaction_resummary_delta, 4);
    // Re-serialize and re-parse to confirm symmetry.
    let reserialized = toml::to_string(&parsed).unwrap();
    let reparsed: AgentLoopConfig = toml::from_str(&reserialized).unwrap();
    assert_eq!(reparsed.compaction_strategy, CompactionStrategy::Preview);
    assert_eq!(reparsed.compaction_resummary_delta, 4);
}

#[test]
fn test_compaction_strategy_rejects_unknown_variant() {
    let toml = "compaction_strategy = \"semantic\"\n";
    let err = toml::from_str::<AgentLoopConfig>(toml).unwrap_err();
    assert!(
        err.to_string().contains("unknown variant") || err.to_string().contains("expected"),
        "expected a variant error, got: {err}"
    );
}

#[test]
fn test_compaction_strategy_archive_round_trips_with_retention() {
    let toml = r#"
max_turns = 15
compression_threshold = 0.5
protect_last_n = 20
compaction_strategy = "archive"
compaction_archive_retention = 12
"#;
    let parsed: AgentLoopConfig = toml::from_str(toml).unwrap();
    assert_eq!(parsed.compaction_strategy, CompactionStrategy::Archive);
    assert_eq!(parsed.compaction_archive_retention, 12);
    assert_eq!(parsed.compaction_strategy.as_str(), "archive");
    // Re-serialize and re-parse to confirm symmetry.
    let reserialized = toml::to_string(&parsed).unwrap();
    let reparsed: AgentLoopConfig = toml::from_str(&reserialized).unwrap();
    assert_eq!(reparsed.compaction_strategy, CompactionStrategy::Archive);
    assert_eq!(reparsed.compaction_archive_retention, 12);
}

#[test]
fn test_compaction_archive_retention_defaults_to_five() {
    // No key → 5; `0` is the explicit unbounded pin and survives a round
    // trip rather than being normalized away.
    let default = AgentLoopConfig::default();
    assert_eq!(default.compaction_archive_retention, 5);
    let parsed: AgentLoopConfig = toml::from_str("compaction_archive_retention = 0\n").unwrap();
    assert_eq!(parsed.compaction_archive_retention, 0);
}

#[test]
fn test_context_window_tokens_defaults_to_32k() {
    // No key → the shared baseline, so the meter, the pressure estimator, and
    // the config default cannot drift apart.
    let default = AgentLoopConfig::default();
    assert_eq!(
        default.context_window_tokens,
        shared::compaction::DEFAULT_CONTEXT_WINDOW_TOKENS
    );
    assert_eq!(default.context_window_tokens, 32_000);
}

#[test]
fn test_context_window_tokens_round_trips() {
    let toml = r#"
max_turns = 15
compression_threshold = 0.5
protect_last_n = 20
compaction_strategy = "llm"
compaction_resummary_delta = 8
context_window_tokens = 200000
"#;
    let parsed: AgentLoopConfig = toml::from_str(toml).unwrap();
    assert_eq!(parsed.context_window_tokens, 200_000);
    // Re-serialize and re-parse to confirm symmetry.
    let reserialized = toml::to_string(&parsed).unwrap();
    let reparsed: AgentLoopConfig = toml::from_str(&reserialized).unwrap();
    assert_eq!(reparsed.context_window_tokens, 200_000);
}

#[test]
fn default_command_policy_admits_read_only_git_inspection() {
    // A live swarm session burned ~10 turns on policy denials reaching for
    // exactly these while verifying child commits (`git show --stat <sha>`,
    // `git cat-file -p <sha>:<path>`, `git worktree list`,
    // `git for-each-ref`, `git fsck --unreachable`). The default policy must
    // admit read-only repository inspection so agents can audit history and
    // worktree state without an operator rule.
    let policy = default_operator_command_policy();
    use shared::command_policy::CommandWorkspaceAccess;
    for args in [
        vec!["show", "--stat", "--oneline", "abc123"],
        vec!["cat-file", "-p", "abc123:src/lib.rs"],
        vec!["for-each-ref", "--format=%(refname)"],
        vec!["fsck", "--unreachable", "--no-reflogs"],
        vec!["blame", "src/lib.rs"],
        vec!["ls-files"],
        vec!["ls-tree", "HEAD"],
        vec!["describe", "--tags"],
        vec!["reflog"],
        vec!["shortlog", "-s"],
        vec!["worktree", "list"],
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        let matched = policy.matching_rule("git", &args);
        assert!(
            matched.is_some(),
            "default policy must admit read-only `git {}`",
            args.join(" ")
        );
        assert_eq!(
            matched.unwrap().workspace_access,
            CommandWorkspaceAccess::ReadOnly,
            "`git {}` must be read-only",
            args.join(" ")
        );
    }
}

#[test]
fn default_command_policy_admits_version_probes() {
    // The post_generator session burned five policy denials probing for
    // runtimes (`uv --version`, `nodejs --version`, `deno --version`,
    // `bash -lc command -v node`, `/opt/homebrew/bin/node --version`) before
    // real work started. Version/name probes are read-only environment reads
    // and must pass; shell wrappers stay excluded (arg-level matching cannot
    // see through them, and `which` is the exec-able equivalent).
    let policy = default_operator_command_policy();
    use shared::command_policy::CommandWorkspaceAccess;
    for (executable, args) in [
        ("which", vec!["node"]),
        ("uv", vec!["--version"]),
        ("cargo", vec!["--version"]),
        ("python", vec!["--version"]),
        ("python3", vec!["--version"]),
        ("nodejs", vec!["--version"]),
        ("deno", vec!["--version"]),
        ("bun", vec!["--version"]),
        ("go", vec!["version"]),
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        let matched = policy.matching_rule(executable, &args);
        assert!(
            matched.is_some(),
            "default policy must admit `{executable} {}`",
            args.join(" ")
        );
        assert_eq!(
            matched.unwrap().workspace_access,
            CommandWorkspaceAccess::ReadOnly,
            "`{executable} {}` must be read-only",
            args.join(" ")
        );
    }
    // The shell-wrapper route stays denied.
    let args: Vec<String> = ["-lc", "command -v node"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert!(
        policy.matching_rule("bash", &args).is_none(),
        "shell wrappers must stay outside the default policy"
    );
}

#[test]
fn default_command_policy_admits_date_for_timestamp_minting() {
    // Models date durable records (ledgers, run reports) with `date -u`;
    // each call is a pure environment read, and a policy float per call is
    // pure friction on that path (observed: an audit run floated two `date`
    // approvals and stalled 2.5 minutes on the first).
    let policy = default_operator_command_policy();
    use shared::command_policy::CommandWorkspaceAccess;
    let args: Vec<String> = ["-u", "'+%Y-%m-%dT%H:%M:%SZ'"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    let matched = policy.matching_rule("date", &args);
    assert!(
        matched.is_some(),
        "default policy must admit read-only `date`"
    );
    assert_eq!(
        matched.unwrap().workspace_access,
        CommandWorkspaceAccess::ReadOnly,
        "`date` must be read-only"
    );
}

#[test]
fn default_command_policy_allows_common_test_runners() {
    // A coding agent that can't run its own tests isn't a daily driver.
    // The default operator policy must let the agent execute the test
    // suites it writes for the common stacks, not just cargo. ReadWrite
    // because running a suite writes build artifacts.
    let policy = default_operator_command_policy();
    use shared::command_policy::CommandWorkspaceAccess;
    for (exec, prefix) in [
        ("cargo", &["check"][..]),
        ("cargo", &["test"][..]),
        ("cargo", &["fmt"][..]),
        ("cargo", &["build"][..]),
        ("cargo", &["clippy"][..]),
        ("uv", &["run"][..]),
        ("python", &[][..]),
        ("python3", &[][..]),
        ("pytest", &[][..]),
        ("node", &[][..]),
        ("npm", &[][..]),
        ("npx", &[][..]),
        ("go", &[][..]),
        ("rustc", &[][..]),
        ("mkdir", &["-p"][..]),
        ("cargo", &["rustc"][..]),
        ("cargo", &["generate-lockfile"][..]),
    ] {
        let args: Vec<String> = prefix.iter().map(|s| s.to_string()).collect();
        let matched = policy.matching_rule(exec, &args);
        assert!(
            matched.is_some(),
            "default policy missing rule for `{exec}`"
        );
        assert_eq!(
            matched.unwrap().workspace_access,
            CommandWorkspaceAccess::ReadWrite,
            "default policy for `{exec}` must be ReadWrite so tests can write artifacts"
        );
        // Network stays off by default — a test run shouldn't need it, and
        // flipping it on is an explicit operator decision.
        assert!(
            !matched.unwrap().network,
            "`{exec}` must not get network by default"
        );
    }

    assert_eq!(
        policy
            .matching_rule("cargo", &["metadata".to_string()])
            .map(|rule| rule.workspace_access),
        Some(CommandWorkspaceAccess::ReadOnly),
        "default policy missing read-only Cargo metadata rule"
    );
    assert!(policy
        .matching_rule(
            "cargo",
            &[
                "--offline".to_string(),
                "test".to_string(),
                "--all-features".to_string()
            ]
        )
        .is_some());

    for exec in ["cat", "find", "grep", "head", "sed", "tail"] {
        assert_eq!(
            policy
                .matching_rule(exec, &["src/lib.rs".to_string()])
                .map(|rule| rule.workspace_access),
            Some(CommandWorkspaceAccess::ReadOnly),
            "default policy missing read-only inspection rule for `{exec}`"
        );
    }
    let tree = policy
        .matching_rule("cargo", &["tree".to_string()])
        .expect("default policy missing cargo tree rule");
    assert_eq!(tree.workspace_access, CommandWorkspaceAccess::ReadOnly);
    assert!(!tree.network);
}

#[test]
fn default_command_policy_allows_git_worktree_writes() {
    // A coding agent that can't land its own work on the local branch is a
    // demo, not a daily driver (e2e soak F9). The default policy must match
    // the local worktree-mutation git verbs at ReadWrite, keep the
    // inspection verbs ReadOnly, and leave the destructive/network verbs
    // unmatched so they still require explicit operator policy.
    let policy = default_operator_command_policy();
    use shared::command_policy::CommandWorkspaceAccess;
    for verb in [
        "add", "commit", "switch", "stash", "tag", "merge", "mv", "rm",
    ] {
        let matched = policy
            .matching_rule("git", &[verb.to_string()])
            .unwrap_or_else(|| panic!("default policy missing git `{verb}` rule"));
        assert_eq!(
            matched.workspace_access,
            CommandWorkspaceAccess::ReadWrite,
            "git `{verb}` must be ReadWrite so the agent can land work"
        );
        assert!(
            !matched.network,
            "git `{verb}` must not get network by default"
        );
    }
    for verb in ["status", "diff", "log", "show", "branch", "rev-parse"] {
        assert_eq!(
            policy
                .matching_rule("git", &[verb.to_string()])
                .map(|rule| rule.workspace_access),
            Some(CommandWorkspaceAccess::ReadOnly),
            "git `{verb}` must stay read-only in the default policy"
        );
    }
    // Locating the repository root is the first command a run issues when its
    // git state looks wrong; a live swarm child burned turns on the denial.
    assert_eq!(
        policy
            .matching_rule(
                "git",
                &["rev-parse".to_string(), "--show-toplevel".to_string()]
            )
            .map(|rule| rule.workspace_access),
        Some(CommandWorkspaceAccess::ReadOnly),
        "`git rev-parse --show-toplevel` must match the default policy"
    );
    for verb in [
        "push", "pull", "fetch", "reset", "clean", "checkout", "restore", "rebase",
    ] {
        assert!(
            policy.matching_rule("git", &[verb.to_string()]).is_none(),
            "git `{verb}` must remain unmatched — destructive or network-bound, operator policy only"
        );
    }
}

#[test]
fn test_features_section_parses_partially() {
    // A partial [features] section fills missing flags from defaults —
    // existing configs keep today's behavior without an edit.
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
memory_path = "/tmp/oxmark/memory.db"
max_iterations = 10
temperature = 0.8

[tools]

[security]
sandbox_mode = "non-main"

[features]
skills = false
slash_commands = false
"#;
    let config: Config = toml::from_str(toml).unwrap();
    assert!(!config.features.skills);
    assert!(!config.features.slash_commands);
    // Unset flags fall back to their defaults.
    assert!(config.features.question);
    // A retired double-gate key fails loud (deny_unknown_fields names it)
    // so an operator config can't silently keep a dead knob.
    let stale = toml.replace("skills = false", "swarm = false");
    let error = toml::from_str::<Config>(&stale).unwrap_err();
    assert!(
        error.to_string().contains("swarm"),
        "expected retired-key rejection, got: {error}"
    );
}

#[test]
fn test_features_absent_defaults_to_all_today() {
    // No [features] section at all → every flag keeps current behavior.
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
memory_path = "/tmp/oxmark/memory.db"
max_iterations = 10
temperature = 0.8

[tools]

[security]
sandbox_mode = "non-main"
"#;
    let config: Config = toml::from_str(toml).unwrap();
    assert_eq!(config.features, FeatureFlags::default());
    assert!(config.features.skills);
    assert!(config.features.slash_commands);
}

#[test]
fn test_features_unknown_key_rejected() {
    let toml = r#"
[gateway]
port = 18789
bind = "127.0.0.1"

[gateway.auth]
token = "test-token"

[agent]
model = "auto"
workspace = "/tmp/oxmark"
memory_path = "/tmp/oxmark/memory.db"
max_iterations = 10
temperature = 0.8

[tools]

[security]
sandbox_mode = "non-main"

[features]
bogus = true
"#;
    let error = toml::from_str::<Config>(toml).unwrap_err();
    assert!(
        error.to_string().contains("bogus"),
        "expected an unknown-field error, got: {error}"
    );
}

#[test]
fn test_features_round_trips() {
    let config = Config {
        features: FeatureFlags {
            skills: false,
            question: false,
            ..FeatureFlags::default()
        },
        ..Config::default()
    };
    let serialized = toml::to_string(&config).unwrap();
    let reparsed: Config = toml::from_str(&serialized).unwrap();
    assert_eq!(reparsed.features, config.features);
    assert!(!reparsed.features.skills);
    assert!(!reparsed.features.question);
}

#[test]
fn swarm_section_toggle_round_trips() {
    // The former `features.swarm` double-gate collapsed into the section:
    // `[swarm] enabled = false` is the single off-switch.
    let config = Config {
        swarm: SwarmConfig {
            enabled: false,
            ..SwarmConfig::default()
        },
        ..Config::default()
    };
    assert!(toml::from_str::<Config>(&toml::to_string(&config).unwrap()).is_ok());
    assert!(SwarmConfig::default().enabled);
}

#[test]
fn swarm_defaults_to_three_workers() {
    // The 3-up audit (docs/grug-swarm.md): planner overhead
    // amortizes over 2–3 real work units, and free-tier workers rate-limit
    // above 3 concurrent children. 3 is the shipped default; `max_workers`
    // stays 64 (the escape hatch, not the default) and the per-child
    // iteration cap defaults to unset — children inherit the spawning
    // session's turn ceiling instead of a fixed small-model wall.
    let swarm = SwarmConfig::default();
    assert_eq!(swarm.default_workers, 3);
    assert_eq!(swarm.max_workers, 64);
    assert_eq!(swarm.max_iterations, None);
}

#[test]
fn swarm_launch_ramp_defaults_match_the_kimi_verified_constants() {
    // F-SWARM-01: the first 5 children of a wave start at once and each
    // additional child is spaced 700 ms behind its predecessor (the
    // reverse-engineered Kimi scheduler constants); the concurrency
    // semaphore stays the real width bound. `ramp_delay_ms = 0` is the
    // documented off switch.
    let swarm = SwarmConfig::default();
    assert_eq!(swarm.ramp_initial, 5);
    assert_eq!(swarm.ramp_delay_ms, 700);

    // An operator override round-trips through TOML.
    let config = Config {
        swarm: SwarmConfig {
            ramp_initial: 2,
            ramp_delay_ms: 0,
            ..SwarmConfig::default()
        },
        ..Config::default()
    };
    let parsed: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    assert_eq!(parsed.swarm.ramp_initial, 2);
    assert_eq!(parsed.swarm.ramp_delay_ms, 0);

    // A config without the keys parses (serde defaults keep existing TOMLs valid).
    let mut partial = toml::to_string(&Config::default()).unwrap();
    partial = partial.replace("ramp_initial = 5", "");
    partial = partial.replace("ramp_delay_ms = 700", "");
    let parsed: Config = toml::from_str(&partial).unwrap();
    assert_eq!(parsed.swarm.ramp_initial, 5);
    assert_eq!(parsed.swarm.ramp_delay_ms, 700);
}

#[test]
fn swarm_token_budget_defaults_unset_and_round_trips() {
    // F-SWARM-06: runs are unbounded by default (the per-child caps and
    // max_waves stay the structural bounds); an operator-set ceiling counts
    // planner + children together and survives a TOML round trip.
    assert_eq!(SwarmConfig::default().max_total_tokens, None);

    let config = Config {
        swarm: SwarmConfig {
            max_total_tokens: Some(20_000_000),
            ..SwarmConfig::default()
        },
        ..Config::default()
    };
    let parsed: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    assert_eq!(parsed.swarm.max_total_tokens, Some(20_000_000));

    // Existing TOMLs without the key keep parsing to the unbounded default —
    // the serialized `None` omits the key entirely (TOML has no null).
    let toml_str = toml::to_string(&Config::default()).unwrap();
    assert!(!toml_str.contains("max_total_tokens"));
    let parsed: Config = toml::from_str(&toml_str).unwrap();
    assert_eq!(parsed.swarm.max_total_tokens, None);
}

#[test]
fn swarm_token_budget_rejects_zero() {
    // A zero budget forbids every wave — set-but-useless must fail loud at
    // config load, not at the first swarm launch.
    let mut config = Config::default();
    config.swarm.max_total_tokens = Some(0);
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains("swarm.max_total_tokens must be > 0"),
        "{error}"
    );

    config.swarm.max_total_tokens = Some(1);
    config.validate().expect("a positive budget is valid");
}

/// The posture dial's config surface: enum-strict parsing, the built-in
/// default, and the explicit-beats-posture precedence every gate-class
/// pin rides on.
#[test]
fn posture_parsing_default_and_pin_precedence() {
    let config: super::AgentLoopConfig = toml::from_str(
        r#"
            posture = "trusted"
            completion_gate = false
        "#,
    )
    .expect("known posture + pin parse");
    assert_eq!(config.posture, super::Posture::Trusted);
    assert_eq!(config.completion_gate, Some(false));
    assert!(
        config.narration_nudge,
        "existing flags keep their meaning and default"
    );
    assert_eq!(
        config.planning_nudge, None,
        "an unset pin defers to the posture tier map"
    );

    let default: super::AgentLoopConfig = toml::from_str("").expect("defaults parse");
    assert_eq!(
        default.posture,
        super::Posture::Balanced,
        "the built-in default arms the cheap holds and drops the micromanagement ones"
    );

    // Enum-strict: an unknown posture is a config error, never a silent
    // fallback to the most-nudging tier.
    assert!(
        toml::from_str::<super::AgentLoopConfig>("posture = \"handholdong\"").is_err(),
        "typoed posture must fail the parse"
    );
    assert!(
        toml::from_str::<super::AgentLoopConfig>("posture_holding = true").is_err(),
        "deny_unknown_fields rejects stray keys"
    );

    // Precedence: explicit pin wins over the posture's arming, in both
    // directions; unset defers.
    assert!(super::Posture::pin_over_posture(Some(true), false));
    assert!(!super::Posture::pin_over_posture(Some(false), true));
    assert!(super::Posture::pin_over_posture(None, true));
    assert!(!super::Posture::pin_over_posture(None, false));
}

#[test]
fn brain_router_defaults_to_disabled() {
    // Auto routing is opt-in: an absent [brain_router] section must never
    // re-route a send the operator aimed at a pin or the default agent.
    assert!(!BrainRouterConfig::default().enabled);
    let defaults: BrainRouterConfig =
        serde_json::from_str("{}").expect("absent keys apply defaults");
    assert!(!defaults.enabled);
    let explicit: BrainRouterConfig =
        serde_json::from_str(r#"{"enabled": true}"#).expect("explicit enable parses");
    assert!(explicit.enabled);
}
