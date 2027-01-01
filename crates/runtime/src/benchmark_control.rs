//! Runtime impl of [`tools::BenchmarkControlBroker`]. The `benchmark_control`
//! and `benchmark_inspect` tools (in `crates/tools::benchmark_control`) call
//! through this broker; it delegates every operation to the existing
//! [`BenchmarkService`] — the *same* service the gateway's `/api/v1/benchmarks*`
//! routes and the `oxagent benchmark` CLI call — so the three surfaces can never
//! drift on create/run/score logic. Lives in `runtime` (not a feature crate)
//! because it needs `BenchmarkService` + the live `AgentPool`, exactly why the
//! the pty broker impl lives here too.
//!
//! Execution model: `start_run` seeds a `queued` run (durable, visible in the
//! Benchmarks tab and via CLI/gateway) and returns it immediately — the
//! runtime's benchmark drain worker (always running in the gateway/desktop)
//! picks it up. `get_run(wait_seconds)` block-polls until terminal or timeout.

use std::sync::Arc;

use async_trait::async_trait;
use memory::{BenchmarkDefinition, BenchmarkRun, BenchmarkRunQuery, BenchmarkScorecard};
use shared::error::{Error, Result};
use shared::types::ReasoningEffort;
use tools::benchmark_control::{BenchmarkCreateRequest, BenchmarkTargetInfo};
use tools::BenchmarkControlBroker;

use crate::services::BenchmarkService;

/// How often `get_run(wait_seconds)` polls the store while waiting for a run to
/// finish. Matches the approval-broker poll cadence — cheap indexed read, well
/// under any realistic task latency.
const RUN_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// Cap on `get_run(wait_seconds)`, even if the caller asks for more.
const RUN_WAIT_MAX_SECS: u32 = 600;

#[derive(Clone)]
pub struct Broker {
    service: BenchmarkService,
    agents: Arc<agent::AgentPool>,
    config: Arc<config::Config>,
}

impl Broker {
    /// Construct from the shared store + live agent pool + pinned config. The
    /// `BenchmarkService` wraps the store (cheap `Arc` clone); the pool supplies
    /// `resolve_targets` + the target roster; the config supplies each agent's
    /// role for `list_targets`.
    pub fn new(
        store: Arc<memory::Store>,
        agents: Arc<agent::AgentPool>,
        config: Arc<config::Config>,
    ) -> Self {
        Self {
            service: BenchmarkService::new(store, Arc::clone(&config)),
            agents,
            config,
        }
    }
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("benchmark_control::Broker")
            .finish_non_exhaustive()
    }
}

impl Broker {
    /// Write a custom fixture from inline files. Paths are validated
    /// lexically (relative, no `..` components, no absolute paths) and the
    /// fixture_ref must stay inside the configured agent workspace — the
    /// same containment the preset scaffolds get from
    /// `benchmarks::materialize_fixture`. Files overwrite silently (an
    /// authoring session re-materializing a fixture is idempotent).
    async fn write_custom_fixture(
        &self,
        fixture_ref: &str,
        files: Vec<tools::benchmark_control::FixtureFile>,
    ) -> Result<tools::benchmark_control::BenchmarkFixtureInfo> {
        const MAX_CUSTOM_FIXTURE_FILES: usize = 200;
        const MAX_FILE_CHARS: usize = 256 * 1024;

        let trimmed = fixture_ref.trim().trim_matches('/');
        if trimmed.is_empty()
            || trimmed.starts_with('/')
            || trimmed.contains('\\')
            || trimmed
                .split('/')
                .any(|component| component.is_empty() || component == "." || component == "..")
        {
            return Err(Error::Gateway(format!(
                "fixture_ref must be a relative directory under the workspace (e.g. \
                 \"fixtures/my-project\"), got \"{fixture_ref}\""
            )));
        }
        if files.len() > MAX_CUSTOM_FIXTURE_FILES {
            return Err(Error::Gateway(format!(
                "too many fixture files: {} exceeds the {MAX_CUSTOM_FIXTURE_FILES} cap",
                files.len()
            )));
        }
        let mut checked: Vec<(String, String)> = Vec::with_capacity(files.len());
        for file in &files {
            let path = file.path.trim();
            if path.is_empty()
                || path.starts_with('/')
                || path.contains('\\')
                || path
                    .split('/')
                    .any(|component| component.is_empty() || component == "." || component == "..")
            {
                return Err(Error::Gateway(format!(
                    "fixture file paths must be workspace-relative and stay inside the \
                     fixture directory (no '..', no absolute paths), got \"{path}\""
                )));
            }
            if file.content.len() > MAX_FILE_CHARS {
                return Err(Error::Gateway(format!(
                    "fixture file {path} is too large ({} chars; cap {MAX_FILE_CHARS})",
                    file.content.len()
                )));
            }
            checked.push((path.to_string(), file.content.clone()));
        }

        let workspace = self.config.agent.workspace.clone();
        let canonical_parent = workspace
            .canonicalize()
            .map_err(|error| Error::Gateway(format!("resolving agent workspace: {error}")))?;
        let root = canonical_parent.join(trimmed);
        let write_root = root.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            std::fs::create_dir_all(&write_root)
                .map_err(|error| Error::Gateway(format!("creating fixture directory: {error}")))?;
            for (path, content) in &checked {
                let target = write_root.join(path);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        Error::Gateway(format!("creating fixture subdirectory: {error}"))
                    })?;
                }
                std::fs::write(&target, content).map_err(|error| {
                    Error::Gateway(format!("writing fixture file {path}: {error}"))
                })?;
            }
            Ok(())
        })
        .await
        .map_err(|error| Error::Gateway(format!("custom fixture task failed: {error}")))?;
        result?;

        Ok(tools::benchmark_control::BenchmarkFixtureInfo {
            kind: "custom".to_string(),
            fixture_ref: trimmed.to_string(),
            path: root.to_string_lossy().to_string(),
        })
    }
}

/// Host-side definition checks the benchmarks crate cannot run (it has no
/// config dependency): per-task `additional_write_roots` must normalize
/// cleanly against masked operator state — absolute, traversal-free, and
/// never sitting inside (or containing) a masked state dir. The same rule the
/// operator's own `additional_workspaces` is held to, applied at every
/// definition save/validate path.
fn host_definition_errors(definition: &BenchmarkDefinition) -> Vec<String> {
    let masked = config::masked_state_dir_candidates();
    let mut errors = Vec::new();
    for task in &definition.tasks {
        if let Err(error) =
            config::normalize_additional_workspaces(&task.additional_write_roots, &masked)
        {
            errors.push(format!(
                "task '{}' additional_write_roots: {}",
                task.task_id, error
            ));
        }
    }
    errors
}

#[async_trait]
impl BenchmarkControlBroker for Broker {
    async fn create_benchmark(
        &self,
        request: BenchmarkCreateRequest,
    ) -> Result<BenchmarkDefinition> {
        self.service.recover_abandoned().await?;
        let definition = resolve_create_request(request)?;
        let mut errors = benchmarks::validate_definition(&definition);
        errors.extend(host_definition_errors(&definition));
        if !errors.is_empty() {
            return Err(Error::Gateway(format!(
                "Invalid benchmark definition: {}",
                errors.join("; ")
            )));
        }
        self.service.upsert_definition(definition).await
    }

    async fn delete_definition(&self, benchmark_id: String) -> Result<()> {
        self.service.delete_definition(&benchmark_id).await
    }

    async fn create_fixture(
        &self,
        kind: String,
        path: Option<String>,
        files: Vec<tools::benchmark_control::FixtureFile>,
        fixture_ref: Option<String>,
    ) -> Result<tools::benchmark_control::BenchmarkFixtureInfo> {
        // Custom mode: write inline files under `fixture_ref` inside the
        // configured agent workspace. This is how an agent-steered authoring
        // session materializes a CUSTOM fixture — its own workspace is the
        // session directory, so its workspace tools cannot reach the agent
        // workspace root where run-time fixture_ref resolution happens (F21).
        if !files.is_empty() {
            let fixture_ref = fixture_ref.ok_or_else(|| {
                Error::Gateway(
                    "fixture_ref is required when writing custom fixture files (the \
                     workspace-relative directory to create, e.g. \"fixtures/my-project\")"
                        .to_string(),
                )
            })?;
            return self.write_custom_fixture(&fixture_ref, files).await;
        }

        // Same reduction as the gateway's `/benchmark-authoring/fixture` route:
        // the shared `benchmarks::materialize_fixture` owns path rules + file
        // contents. Filesystem work is blocking, so keep it off the Tokio
        // worker thread. The workspace comes from the pinned config (the same
        // root the fixture route reads from the live generation).
        let workspace = self.config.agent.workspace.clone();
        let result = tokio::task::spawn_blocking(move || {
            benchmarks::materialize_fixture(&kind, path.as_deref(), &workspace)
        })
        .await
        .map_err(|error| Error::Gateway(format!("fixture materialization task failed: {error}")))?;
        result
            .map(|fixture| tools::benchmark_control::BenchmarkFixtureInfo {
                kind: fixture.kind,
                fixture_ref: fixture.fixture_ref,
                path: fixture.path,
            })
            .map_err(|error| Error::Gateway(error.to_string()))
    }

    async fn start_run(
        &self,
        benchmark_id: String,
        request: shared::api::CreateBenchmarkRunRequest,
    ) -> Result<BenchmarkRun> {
        if let Some(temperature) = request.temperature {
            if !(0.0..=2.0).contains(&temperature) {
                return Err(Error::Gateway(format!(
                    "temperature must be in [0.0, 2.0], got {temperature}"
                )));
            }
        }
        if let Some(max_turns) = request.max_turns {
            if max_turns == 0 {
                return Err(Error::Gateway("max_turns must be at least 1.".to_string()));
            }
        }
        if let Some(effort) = request.reasoning_effort.as_deref() {
            if ReasoningEffort::parse(effort).is_none() {
                return Err(Error::Gateway(format!(
                    "reasoning_effort must be one of \
                     off|minimal|low|medium|high|max, got '{effort}'"
                )));
            }
        }
        self.service.recover_abandoned().await?;
        let definition = self
            .service
            .definition(&benchmark_id)
            .await?
            .ok_or_else(|| {
                Error::Gateway(format!(
                "Benchmark `{benchmark_id}` not found. Create it first (benchmark_control create) \
                 or list what exists (benchmark_inspect list_definitions)."
            ))
            })?;
        let targets = self
            .service
            .resolve_targets(&self.agents, &request.agents)
            .await
            .map_err(|error| Error::Gateway(error.to_string()))?;
        let run = self.service.seed_queued_run(
            &definition,
            targets,
            request.temperature,
            request.samples,
            request.max_turns,
            request.reasoning_effort.as_deref(),
            request.cell_concurrency,
        )?;
        self.service.upsert_run(run.clone()).await?;
        Ok(run)
    }

    async fn cancel_run(&self, run_id: String) -> Result<Option<BenchmarkRun>> {
        let full = self.full_run_id(&run_id).await?;
        match full {
            Some(id) => self.service.cancel(&id).await,
            None => Ok(None),
        }
    }

    async fn delete_run(&self, run_id: String) -> Result<()> {
        let full = self.full_run_id(&run_id).await?;
        match full {
            Some(id) => self.service.delete_run(&id).await,
            None => Ok(()),
        }
    }

    async fn label_run(
        &self,
        run_id: String,
        label: Option<String>,
    ) -> Result<Option<BenchmarkRun>> {
        let full = self.full_run_id(&run_id).await?;
        match full {
            Some(id) => self.service.label(&id, label.as_deref()).await,
            None => Ok(None),
        }
    }

    async fn list_definitions(&self) -> Result<Vec<BenchmarkDefinition>> {
        self.service.list_definitions().await
    }

    async fn get_definition(&self, benchmark_id: String) -> Result<Option<BenchmarkDefinition>> {
        self.service.definition(&benchmark_id).await
    }

    async fn validate_benchmark(&self, request: BenchmarkCreateRequest) -> Result<Vec<String>> {
        // The same resolution + validator `create_benchmark` runs — exposed
        // without the persist so the model can dry-run any input (per-task
        // errors, nothing stored) instead of probing the schema through
        // failed upserts.
        let definition = resolve_create_request(request)?;
        let mut errors = benchmarks::validate_definition(&definition);
        errors.extend(host_definition_errors(&definition));
        Ok(errors)
    }

    async fn upsert_task(
        &self,
        benchmark_id: String,
        task: memory::BenchmarkTask,
    ) -> Result<BenchmarkDefinition> {
        let mut definition = self
            .service
            .definition(&benchmark_id)
            .await?
            .ok_or_else(|| {
                Error::Gateway(format!(
                    "Benchmark `{benchmark_id}` not found. Create it first (benchmark_control \
                     create) or list what exists (benchmark_inspect list_definitions)."
                ))
            })?;
        // The parent owns the task's benchmark_id: a model that copy-pasted a
        // task from another definition gets it re-homed instead of a shape
        // mismatch error, and the re-homing is visible in the result.
        let mut inserted = task;
        inserted.benchmark_id = definition.benchmark_id.clone();
        match definition
            .tasks
            .iter_mut()
            .find(|existing| existing.task_id == inserted.task_id)
        {
            Some(existing) => *existing = inserted,
            None => definition.tasks.push(inserted),
        }
        // Renumber ordinals by list position so a new task appended at the end
        // orders after the existing cells regardless of the ordinal it arrived
        // with.
        for (ordinal, task) in definition.tasks.iter_mut().enumerate() {
            task.ordinal = ordinal as i64;
        }
        let mut errors = benchmarks::validate_definition(&definition);
        errors.extend(host_definition_errors(&definition));
        if !errors.is_empty() {
            return Err(Error::Gateway(format!(
                "The definition would be invalid after this upsert (nothing was persisted): {}",
                errors.join("; ")
            )));
        }
        self.service.upsert_definition(definition).await
    }

    async fn list_runs(&self, query: BenchmarkRunQuery) -> Result<Vec<BenchmarkRun>> {
        self.service.list_runs(query).await
    }

    async fn get_run(
        &self,
        run_id: String,
        wait_seconds: Option<u32>,
    ) -> Result<Option<BenchmarkRun>> {
        let full = match self.full_run_id(&run_id).await? {
            Some(id) => id,
            None => return Ok(None),
        };
        let mut run = match self.service.run(&full).await? {
            Some(run) => run,
            None => return Ok(None),
        };
        if let Some(secs) = wait_seconds {
            let deadline = tokio::time::Instant::now()
                + std::time::Duration::from_secs(secs.min(RUN_WAIT_MAX_SECS) as u64);
            while !benchmarks::is_terminal(&run.status) && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(RUN_POLL_INTERVAL).await;
                if let Some(fresh) = self.service.run(&full).await? {
                    run = fresh;
                } else {
                    break;
                }
            }
        }
        Ok(Some(run))
    }

    async fn scorecard(
        &self,
        run_id: String,
        format: String,
    ) -> Result<Option<BenchmarkScorecard>> {
        let full = self.full_run_id(&run_id).await?;
        match full {
            Some(id) => self.service.scorecard(&id, &format).await,
            None => Ok(None),
        }
    }

    async fn list_targets(&self) -> Result<Vec<BenchmarkTargetInfo>> {
        let statuses = self.agents.statuses_snapshot().await;
        let mut targets = Vec::with_capacity(statuses.len() + 1);
        // Synthesize an `auto` entry pointing at the default agent so the model
        // sees that `["auto"]` is a valid target (resolve_targets accepts it).
        if let Some(default) = statuses.iter().find(|status| status.is_default) {
            targets.push(BenchmarkTargetInfo {
                id: agent::AUTO_AGENT_ID.to_string(),
                model: default.model.clone(),
                provider_type: provider_type_str(default.provider_type).to_string(),
                base_url: default.base_url.clone(),
                role: "default".to_string(),
            });
        }
        for status in statuses {
            let profile = self.config.multi_agent.agents.get(&status.id);
            // An archived profile is a retired model: it is not OFFERED as a run
            // target (the composer picker, swarm roster, and run wizard all skip
            // it), so this roster — the desktop `/benchmarks/targets` route and
            // the model-facing `benchmark_control` tool — must skip it too.
            // Resolution is untouched: a stored target list or an explicit id
            // still runs, the same visibility-not-revocation contract archiving
            // holds everywhere else.
            if profile.is_some_and(|agent| agent.archived) {
                continue;
            }
            let role = profile
                .map(|agent| role_str(agent.role).to_string())
                .unwrap_or_default();
            targets.push(BenchmarkTargetInfo {
                id: status.id,
                model: status.model,
                provider_type: provider_type_str(status.provider_type).to_string(),
                base_url: status.base_url,
                role,
            });
        }
        // External Pier targets: one entry per configured `[benchmark.pier
        // .targets]` name. The id is what a run's target list carries; the
        // model is display/analytic metadata only (Pier owns real sampling).
        if self.config.benchmark.pier.enabled {
            for (name, target) in &self.config.benchmark.pier.targets {
                targets.push(BenchmarkTargetInfo {
                    id: format!("pier:{name}"),
                    model: target.model.clone(),
                    provider_type: "external".to_string(),
                    base_url: String::new(),
                    role: "pier".to_string(),
                });
            }
        }
        Ok(targets)
    }

    async fn authoring(&self) -> Result<serde_json::Value> {
        Ok(benchmarks::authoring_metadata())
    }

    fn authoring_section_index(&self) -> serde_json::Value {
        benchmarks::authoring_section_index()
    }

    fn authoring_section(&self, section: &str) -> Option<serde_json::Value> {
        benchmarks::authoring_metadata_section(section)
    }
}

impl Broker {
    /// Resolve a run id that may be a full id or a short prefix (the 8-char form
    /// `list_runs` shows). `None` when nothing matches so the tool can surface a
    /// clean "no run matched" message instead of an error.
    async fn full_run_id(&self, requested: &str) -> Result<Option<String>> {
        match self.service.resolve_run_id(requested).await {
            Ok(full) => Ok(Some(full)),
            Err(_) => Ok(None),
        }
    }
}

/// Resolve a create intent (template / definition / scaffold) to a definition,
/// enforcing mutual exclusivity. Mirrors the gateway's `create_benchmark`
/// handler so the two surfaces accept the same inputs.
///
/// `new_id` forks the resolved definition: the same tasks under a new suite
/// id, with the task ids namespaced to it. A stored definition is immutable
/// once runs exist, so a fork is how the repo's current template is measured
/// *beside* a suite's history rather than over it.
fn resolve_create_request(request: BenchmarkCreateRequest) -> Result<BenchmarkDefinition> {
    let inputs = [
        request.template.is_some(),
        request.definition.is_some(),
        request.scaffold.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if inputs > 1 {
        return Err(Error::Tool(
            "Provide only one of template, definition, or scaffold.".to_string(),
        ));
    }
    let definition = if let Some(template) = request.template {
        match benchmarks::benchmark_from_template(&template) {
            Some(benchmark) => benchmark,
            None => {
                return Err(Error::Tool(format!(
                    "Unknown benchmark template `{template}`. Valid: {}.",
                    shared::api::BENCHMARK_TEMPLATE_IDS.join(", ")
                )))
            }
        }
    } else if let Some(definition) = request.definition {
        definition
    } else if let Some(scaffold) = request.scaffold {
        let steps = scaffold
            .steps
            .into_iter()
            .map(|step| step.trim().to_string())
            .filter(|step| !step.is_empty())
            .collect::<Vec<_>>();
        if steps.is_empty() {
            return Err(Error::Tool(
                "Scaffold must include at least one non-empty step.".to_string(),
            ));
        }
        benchmarks::benchmark_from_steps(&scaffold.id, &scaffold.name, scaffold.description, steps)
    } else {
        // No input → default to the canonical suite (mirrors the gateway handler).
        benchmarks::default_benchmark()
    };
    // The fork: the same tasks under a new suite id, with the task ids
    // namespaced to it.
    Ok(match request.new_id {
        Some(new_id) => {
            let new_id = new_id.trim();
            if new_id.is_empty() {
                return Err(Error::Tool(
                    "`new_id` must name the suite the fork is stored as.".to_string(),
                ));
            }
            benchmarks::fork_definition(&definition, new_id)
        }
        None => definition,
    })
}

fn provider_type_str(provider_type: llm_providers::ProviderType) -> &'static str {
    match provider_type {
        llm_providers::ProviderType::Local => "local",
        llm_providers::ProviderType::Cloud => "cloud",
        llm_providers::ProviderType::Hybrid => "hybrid",
    }
}

fn role_str(role: llm_providers::AgentRole) -> &'static str {
    match role {
        llm_providers::AgentRole::Big => "big",
        llm_providers::AgentRole::Small => "small",
    }
}

#[cfg(test)]
mod tests;
