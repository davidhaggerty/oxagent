use super::*;
use skills::SkillCatalog;

/// The live tool catalog shared into tools that need post-build catalog
/// access — the tool is registered *into* the catalog, so the cell cannot be
/// passed full at construction. The host backfills it right after `build()`.
pub type SharedToolCatalogCell =
    std::sync::Arc<tokio::sync::RwLock<Option<std::sync::Arc<ToolCatalog>>>>;

#[derive(Debug, Clone, Default)]
pub(crate) struct SkillLoadTool {
    /// Backfilled by the host after catalog build; `None` in direct
    /// construction (tests, embedded hosts) disables dispatch steering.
    catalog_cell: Option<SharedToolCatalogCell>,
}

impl SkillLoadTool {
    /// The registered form: the tool plus the cell the host backfills with
    /// the built catalog.
    pub fn new() -> (Self, SharedToolCatalogCell) {
        let catalog_cell = std::sync::Arc::new(tokio::sync::RwLock::new(None));
        (
            Self {
                catalog_cell: Some(std::sync::Arc::clone(&catalog_cell)),
            },
            catalog_cell,
        )
    }
}

#[derive(Debug, Deserialize)]
pub struct SkillLoadParams {
    pub name: String,
    #[serde(default)]
    pub resource: Option<PathBuf>,
}

#[async_trait]
impl Tool for SkillLoadTool {
    fn name(&self) -> &str {
        "skill_load"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/skill-load-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "resource": { "type": "string" }
                },
                "required": ["name"]
            }),
        )
        .with_short_description("Load a skill package (SKILL.md) into context.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: SkillLoadParams =
            serde_json::from_value(params).map_err(|error| invalid_params("skill_load", &error))?;
        let allowed = tool_config_string_list(&ctx, self.name(), "allowed_skills");
        if ctx.channel == "benchmark" && allowed.is_none() {
            return Err(Error::Tool(
                "skill_load requires an explicit benchmark skill allowlist".to_string(),
            ));
        }
        if allowed
            .as_ref()
            .is_some_and(|names| !names.iter().any(|name| name == &params.name))
        {
            return Err(Error::Tool(format!(
                "Skill '{}' is not allowed for this run",
                params.name
            )));
        }

        let scope = if ctx.channel == "benchmark" {
            "benchmark"
        } else {
            "operator"
        };

        // Dispatch steering: the system-prompt tool index advertises every
        // surface tool as a `name — summary` line, and a model that
        // knows skill-style harnesses answers one with
        // `skill_load`. Answer the mismatch here instead of a bare
        // name-validation error the model cannot act on.
        if let Some(catalog_cell) = &self.catalog_cell {
            let guard = catalog_cell.read().await;
            if let Some(catalog) = guard.as_ref() {
                if catalog.has(&params.name) {
                    return Ok(ToolResult {
                        tool_name: self.name().to_string(),
                        output: format!(
                            "'{}' is a tool, not a skill — call it by name as a \
                             tool call. skill_load loads SKILL.md packages only.",
                            params.name
                        ),
                        error: None,
                        data: Some(serde_json::json!({
                            "steered_to_tool": params.name,
                        })),
                    });
                }
            }
        }

        // Skill content lives canonically on the filesystem; SQLite holds no
        // content registry — it only records usage (agent_flight_skills) and
        // task allowlists (benchmark_tasks.allowed_skills_json). Discovery
        // MUST mirror the brief builder, `/skill`, and the gateway Skills
        // tab: multi-scope (`discover_all`) through the runtime-resolved
        // user/bundled roots when present, workspace-only otherwise
        // (benchmarks clear the roots so isolated fixtures stay hermetic).
        // A workspace-only `discover` here would list a user-tier skill in
        // the brief and then fail its own load with "unknown skill".
        let user_root = ctx.config.agent.loop_config.skills_user_root.as_deref();
        let bundled_root = ctx.config.agent.loop_config.skills_bundled_root.as_deref();
        let catalog = if user_root.is_none() && bundled_root.is_none() {
            SkillCatalog::discover(&ctx.workspace)?
        } else {
            SkillCatalog::discover_all(&ctx.workspace, bundled_root, user_root)?
        };
        // User-invocation-only policy (`disable-model-invocation: true`,
        // dsh/ZCode parity): `skill_load` IS the model's invocation channel,
        // so a flagged skill answers with the policy — model-visible, not a
        // bare error. `/skill`, the CLI, and the gateway Skills tab load it
        // directly and are untouched.
        if let Some(summary) = catalog.list().iter().find(|s| s.name == params.name) {
            if summary.disable_model_invocation {
                return Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: format!(
                        "skill '{}' is user-invocation-only \
                         (disable-model-invocation: true) — the operator \
                         invokes it; it is not loadable by the model.",
                        params.name
                    ),
                    error: None,
                    data: Some(serde_json::json!({
                        "skill_name": params.name,
                        "skill_user_invocation_only": true,
                    })),
                });
            }
        }
        // A package that could not be loaded answers with its reason, and
        // the model is TOLD — never a failed run over a file the operator
        // can fix. The product's own doctrine for an unknown tool name is
        // the same shape: a model-visible result, not a broken turn.
        if let Some(broken) = catalog
            .broken_skills()
            .iter()
            .find(|entry| entry.name == params.name)
        {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: format!(
                    "skill '{}' could not be loaded: {}",
                    broken.name, broken.reason
                ),
                error: None,
                data: Some(serde_json::json!({
                    "skill_name": broken.name,
                    "skill_broken": true,
                    "reason": broken.reason,
                })),
            });
        }
        let (output, summary, resource) = match params
            .resource
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            Some(resource) => {
                let bytes = catalog.read_resource(&params.name, resource)?;
                let text = String::from_utf8(bytes).map_err(|_| {
                    Error::Tool(format!(
                        "Skill resource '{}' is not UTF-8 text",
                        resource.display()
                    ))
                })?;
                let summary = catalog.load(&params.name)?.summary;
                (text, summary, Some(resource.display().to_string()))
            }
            None => {
                let document = catalog.load(&params.name)?;
                (document.instructions, document.summary, None)
            }
        };

        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "skill_name": summary.name,
                "description": summary.description,
                "package_hash": summary.package_hash,
                "scope": scope,
                "resource": resource,
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_context::ToolContext;
    use std::collections::HashMap;
    use tempfile::tempdir;

    fn ctx_with_allowed(
        workspace: &Path,
        channel: &str,
        allowed: Option<Vec<&str>>,
    ) -> ToolContext {
        let mut overrides = HashMap::new();
        if let Some(names) = allowed {
            overrides.insert(
                "skill_load".to_string(),
                HashMap::from([(
                    "allowed_skills".to_string(),
                    serde_json::to_value(names).unwrap(),
                )]),
            );
        }
        let mut config = config::Config::default();
        config.tools.overrides = overrides;
        ToolContext {
            session_id: "test".to_string(),
            user_id: None,
            channel: channel.to_string(),
            workspace: workspace.to_path_buf(),
            config: std::sync::Arc::new(config),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    fn write_package(workspace: &Path, name: &str, instructions: &str) {
        SkillCatalog::create(
            workspace,
            &skills::SkillDraft {
                name: name.to_string(),
                description: format!("Description for {name}."),
                short_description: None,
                when_to_use: None,
                license: None,
                compatibility: None,
                triggers: Vec::new(),
                advertise: true,
                disable_model_invocation: false,
                metadata: std::collections::BTreeMap::new(),
                instructions: instructions.to_string(),
            },
        )
        .unwrap();
    }

    #[tokio::test]
    async fn user_invocation_only_skill_is_refused_by_skill_load() {
        // `skill_load` IS the model's invocation channel, so the
        // `disable-model-invocation` policy lands here: a flagged skill
        // answers with the policy as a model-visible result — never a bare
        // error, never the reserved body.
        let dir = tempdir().unwrap();
        let root = dir.path().join(".agents/skills/operator-runbook");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("SKILL.md"),
            "---\nname: operator-runbook\ndescription: Deploy runbook.\ndisable-model-invocation: true\n---\n# Runbook\n\nManual steps.\n",
        )
        .unwrap();
        let ctx = ctx_with_allowed(dir.path(), "operator", None);

        let result = SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "operator-runbook" }))
            .await
            .unwrap();
        assert!(
            result.output.contains("user-invocation-only"),
            "{}",
            result.output
        );
        assert!(
            !result.output.contains("Manual steps"),
            "the reserved body must not leak through the refusal"
        );
        let data = result.data.unwrap();
        assert_eq!(data["skill_user_invocation_only"], true);
    }

    #[tokio::test]
    async fn loads_skill_document_from_filesystem() {
        let dir = tempdir().unwrap();
        write_package(
            dir.path(),
            "code-review",
            "# Code Review\n\nRun `cargo fmt`.\n",
        );
        let ctx = ctx_with_allowed(dir.path(), "operator", None);

        let result = SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "code-review" }))
            .await
            .unwrap();
        assert!(result.output.contains("Run `cargo fmt`."));
        let data = result.data.unwrap();
        assert_eq!(data["skill_name"], "code-review");
        assert!(data["package_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert_eq!(data["scope"], "operator");
        assert!(data["resource"].is_null());
    }

    #[tokio::test]
    async fn empty_resource_loads_the_document_without_loosening_path_checks() {
        let dir = tempdir().unwrap();
        write_package(dir.path(), "code-review", "Review the diff.");
        let ctx = ctx_with_allowed(dir.path(), "operator", None);
        let tool = SkillLoadTool::default();
        for params in [
            serde_json::json!({"name": "code-review"}),
            serde_json::json!({"name": "code-review", "resource": ""}),
            serde_json::json!({"name": "code-review", "resource": "SKILL.md"}),
        ] {
            let result = tool.execute(ctx.clone(), params.clone()).await.unwrap();
            assert!(result.output.contains("Review the diff."));
            let expected = params.get("resource").filter(|value| *value != "");
            assert_eq!(
                result.data.unwrap()["resource"].as_str(),
                expected.and_then(|value| value.as_str())
            );
        }
        for path in ["../SKILL.md", "/SKILL.md"] {
            let err = tool
                .execute(
                    ctx.clone(),
                    serde_json::json!({"name": "code-review", "resource": path}),
                )
                .await
                .unwrap_err();
            assert!(err.to_string().contains("normalized relative path"));
        }
    }

    /// One broken SKILL.md is its own state, not a failed run: the good
    /// skill beside it still loads, and asking for the broken one answers
    /// with the file and the reason — the product's own doctrine for an
    /// unknown tool name, applied to an unreadable skill.
    #[tokio::test]
    async fn a_broken_skill_leaves_the_good_one_loadable() {
        let dir = tempdir().unwrap();
        write_package(
            dir.path(),
            "code-review",
            "# Code Review\n\nRun `cargo fmt`.\n",
        );
        // A sibling package whose frontmatter does not parse.
        let broken_root = dir.path().join(".agents/skills/broken-skill");
        std::fs::create_dir_all(&broken_root).unwrap();
        std::fs::write(
            broken_root.join("SKILL.md"),
            "---\nname: broken-skill\ndescription: [unclosed\n---\nbody\n",
        )
        .unwrap();
        let ctx = ctx_with_allowed(dir.path(), "operator", None);

        // The good skill loads — the broken sibling does not take it down.
        let result = SkillLoadTool::default()
            .execute(ctx.clone(), serde_json::json!({ "name": "code-review" }))
            .await
            .unwrap();
        assert!(result.output.contains("Run `cargo fmt`."));

        // The broken one answers with its reason, as a model-visible result
        // — never a failed run over a file the operator can fix.
        let broken = SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "broken-skill" }))
            .await
            .unwrap();
        assert!(broken.output.contains("broken-skill"), "{}", broken.output);
        assert!(
            broken.output.contains("could not be loaded"),
            "{}",
            broken.output
        );
        let data = broken.data.unwrap();
        assert_eq!(data["skill_broken"], true);
    }

    #[tokio::test]
    async fn loads_resource_from_filesystem() {
        let dir = tempdir().unwrap();
        write_package(dir.path(), "audited", "# Audited\n\nSee references.\n");
        // Write a resource into the package directory.
        let resource_path = dir.path().join(".agents/skills/audited/checks.md");
        std::fs::write(&resource_path, "check one").unwrap();

        let ctx = ctx_with_allowed(dir.path(), "operator", None);
        let result = SkillLoadTool::default()
            .execute(
                ctx,
                serde_json::json!({
                    "name": "audited",
                    "resource": "checks.md"
                }),
            )
            .await
            .unwrap();
        assert_eq!(result.output, "check one");
        let data = result.data.unwrap();
        assert_eq!(data["resource"], "checks.md");
    }

    #[tokio::test]
    async fn rejects_disallowed_skill_for_benchmark_channel() {
        let dir = tempdir().unwrap();
        write_package(dir.path(), "allowed", "body");
        write_package(dir.path(), "blocked", "body");

        // Benchmark channel requires an allowlist, and only "allowed" is in it.
        let ctx = ctx_with_allowed(dir.path(), "benchmark", Some(vec!["allowed"]));
        assert!(SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "blocked" }),)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn rejects_benchmark_load_without_allowlist() {
        let dir = tempdir().unwrap();
        write_package(dir.path(), "code-review", "body");
        // No allowlist configured for the benchmark channel → hard error.
        let ctx = ctx_with_allowed(dir.path(), "benchmark", None);
        assert!(SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "code-review" }),)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn loads_user_scope_skill_through_configured_roots() {
        // The brief, `/skill`, and the gateway Skills tab all discover through
        // the runtime-resolved user/bundled roots; `skill_load` must resolve
        // the same catalog or every user-tier skill it lists loads as
        // "unknown skill".
        let workspace = tempdir().unwrap();
        let user_root = tempdir().unwrap();
        SkillCatalog::create(
            user_root.path(),
            &skills::SkillDraft {
                name: "xcode-build-sim".to_string(),
                description: "Build and test Xcode projects.".to_string(),
                short_description: None,
                when_to_use: None,
                license: None,
                compatibility: None,
                triggers: Vec::new(),
                advertise: true,
                disable_model_invocation: false,
                metadata: std::collections::BTreeMap::new(),
                instructions: "# Xcode\n\nUse xcodebuild.\n".to_string(),
            },
        )
        .unwrap();

        let mut ctx = ctx_with_allowed(workspace.path(), "operator", None);
        let mut config = config::Config::default();
        // The runtime resolves this to the skills dir itself (`~/.agents/skills`);
        // `create` treats its argument as a workspace and appends `.agents/skills`.
        config.agent.loop_config.skills_user_root = Some(user_root.path().join(".agents/skills"));
        ctx.config = std::sync::Arc::new(config);

        let result = SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "xcode-build-sim" }))
            .await
            .unwrap();
        assert!(result.output.contains("Use xcodebuild."));
        assert_eq!(result.data.unwrap()["skill_name"], "xcode-build-sim");
    }

    #[derive(Debug)]
    struct StubTool(&'static str);

    #[async_trait::async_trait]
    impl Tool for StubTool {
        fn name(&self) -> &str {
            self.0
        }

        fn schema(&self) -> ToolSchema {
            ToolSchema::new(self.0, "stub", serde_json::json!({}))
        }

        async fn execute(
            &self,
            _ctx: ToolContext,
            _params: serde_json::Value,
        ) -> Result<ToolResult> {
            Ok(ToolResult {
                tool_name: self.0.to_string(),
                output: String::new(),
                error: None,
                data: None,
            })
        }
    }

    #[tokio::test]
    async fn steers_to_the_tool_when_the_requested_name_is_a_registered_tool() {
        // Field finding: a model answered a tool index's
        // `enter_plan_mode — …` line with skill_load("enter_plan_mode")
        // and got a bare name-validation error it could not act on. The
        // registered-catalog match must steer instead.
        let (tool, catalog_cell) = SkillLoadTool::new();
        let catalog = crate::ToolCatalogBuilder::new()
            .register(StubTool("enter_plan_mode"))
            .build();
        *catalog_cell.write().await = Some(std::sync::Arc::new(catalog));

        let dir = tempdir().unwrap();
        let ctx = ctx_with_allowed(dir.path(), "operator", None);
        let result = tool
            .execute(ctx, serde_json::json!({ "name": "enter_plan_mode" }))
            .await
            .unwrap();
        assert!(result.output.contains("is a tool, not a skill"));
        assert!(result.output.contains("call it by name"));
        assert_eq!(result.data.unwrap()["steered_to_tool"], "enter_plan_mode");
    }

    #[tokio::test]
    async fn unknown_names_keep_the_validation_error_without_a_catalog() {
        // The cell-less path (direct construction, tests, embedded hosts) is
        // unchanged: an invalid skill name still errors on validation.
        let dir = tempdir().unwrap();
        let ctx = ctx_with_allowed(dir.path(), "operator", None);
        let error = SkillLoadTool::default()
            .execute(ctx, serde_json::json!({ "name": "enter_plan_mode" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("invalid skill name"));
    }
}
