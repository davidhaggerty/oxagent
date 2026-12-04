use super::*;
use crate::cli_util::{confirm_destructive, load_memory, suggest_similar};
use anyhow::Context as _;
use config::{ApprovalPolicy, Config};

#[derive(Subcommand, Debug)]
pub(crate) enum BenchmarkAction {
    /// List stored benchmarks
    List {
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Create a benchmark definition
    Create {
        /// Built-in template to create
        #[arg(long)]
        template: Option<String>,
        /// Store the suite under this id instead of the template's — a fork.
        /// A stored definition is immutable once runs exist, so this is how the
        /// repo's current template is measured beside an existing suite's history.
        #[arg(long = "new-id")]
        new_id: Option<String>,

        /// Benchmark definition JSON file to create or update
        #[arg(long)]
        file: Option<PathBuf>,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Import a Harbor/Pier task dataset as a benchmark definition
    ImportPier {
        /// Harbor dataset root: one subdirectory per task (task.toml + instruction.md)
        #[arg(long)]
        dataset: PathBuf,

        /// Benchmark ID
        #[arg(long, default_value = "deep-swe")]
        id: String,

        /// Display name
        #[arg(long, default_value = "DeepSWE")]
        name: String,

        /// Import exactly these task directories, one per line, in file order —
        /// a recorded subset (e.g. a deterministic sample pinned for a protocol run)
        #[arg(long)]
        tasks_file: Option<PathBuf>,

        /// Import only the first N tasks (sorted by directory name) — pilot subsets
        #[arg(long)]
        limit: Option<usize>,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Write an editable benchmark definition JSON file
    Scaffold {
        /// Output path for the benchmark JSON
        output: PathBuf,

        /// Benchmark ID
        #[arg(long, default_value = "my-agent-benchmark")]
        id: String,

        /// Benchmark display name
        #[arg(long)]
        name: Option<String>,

        /// Number of starter tasks
        #[arg(long, default_value_t = 3)]
        tasks: usize,

        /// Replace an existing output file
        #[arg(long)]
        overwrite: bool,
    },

    /// Show benchmark authoring templates, tools, and scoring presets
    Authoring {
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Run a benchmark against configured provider profiles.
    Run {
        /// Benchmark ID
        benchmark: String,

        /// Provider profile to test. Repeat for multiple targets.
        #[arg(long = "agent")]
        agents: Vec<String>,

        /// Execute in this process instead of delegating to a running gateway.
        /// By default the CLI hands the run to the gateway (fire-and-forget)
        /// and returns immediately; use this flag to force local execution
        /// when no gateway is running or for debugging.
        #[arg(long)]
        in_process: bool,

        /// (In-process only.) Run quietly without a live progress bar. The
        /// process still blocks until the run finishes. Ignored when
        /// delegating to the gateway.
        #[arg(long)]
        detach: bool,

        /// (In-process only.) Show the live progress bar and print the final
        /// scorecard. Kept for compatibility.
        #[arg(long)]
        watch: bool,

        /// Delegate the run to the gateway in the background. Requires a running
        /// gateway; if none is running, starts a managed gateway, prints process
        /// details, and then queues the run. The run survives CLI exit because
        /// the gateway owns it. Mutually exclusive with --in-process.
        #[arg(long)]
        background: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,

        /// Override the per-task turn budget for this run. When omitted, each
        /// task uses its own `max_iterations` (2 for the base OxMark-14 tasks,
        /// up to 24 for the long-horizon ones). Raise this to give weaker
        /// models more iterations to converge on a solution.
        #[arg(long = "max-turns")]
        max_turns: Option<u32>,

        /// Executions per task cell (1–8). The default is the configured
        /// `[gateway.runtime] benchmark_default_samples` (1 unless raised);
        /// values above one run each cell `N` times
        /// and majority-vote the result (maj@k), producing a pass rate with a
        /// confidence interval instead of a point score. Pass 1 for a fast
        /// single-shot check.
        #[arg(long)]
        samples: Option<u32>,

        /// Sampling temperature (0.0–2.0). When omitted, each cell uses its
        /// provider profile's temperature — interactive profiles default to
        /// 1.0 (vendor reasoning models degrade under greedy decoding), and
        /// determinism is opted into per profile. Pass 0.0 for greedy
        /// decoding, and higher values together with --samples for pass@k-
        /// style coverage runs.
        #[arg(long)]
        temperature: Option<f32>,

        /// Cells to run in parallel (1–4). Fan-out buys wall clock with CPU
        /// and provider contention, so duration and tokens/sec are not
        /// comparable across runs at different widths. Omit to use the
        /// benchmark definition's own default, else the configured
        /// `[gateway.runtime] benchmark_cell_concurrency`.
        #[arg(long = "cell-concurrency")]
        cell_concurrency: Option<u32>,
    },

    /// Re-run a completed benchmark with the same targets (in-process)
    Rerun {
        /// Benchmark run ID to re-run
        run_id: String,

        /// Execute in this process instead of delegating to a running gateway.
        #[arg(long)]
        in_process: bool,

        /// Run quietly in the background instead of showing a live progress bar.
        #[arg(long)]
        detach: bool,

        /// Show the live progress bar and print the final scorecard.
        /// Now the default; kept for compatibility.
        #[arg(long)]
        watch: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// List benchmark runs
    Runs {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Filter by target agent
        #[arg(long)]
        agent: Option<String>,

        /// Filter by status: running, queued, passed, partial, failed, cancelled
        #[arg(long)]
        status: Option<String>,

        /// Maximum runs to fetch
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Delete a benchmark definition and all its runs
    Delete {
        /// Benchmark ID
        benchmark: String,
    },

    /// Bulk-delete terminal benchmark runs older than a cutoff (complete /
    /// partial / failed / cancelled — never queued, running, or LABELED — a
    /// label is operator curation and survives both scopes), through the
    /// same cascade as `delete-run`: scorecard, task runs, and the run's
    /// hidden cell sessions (`benchmark:<run>` + `benchmark-task:<run>:…`
    /// with their messages, runs, and receipts). `--dry-run` lists the
    /// candidates without deleting.
    Purge {
        /// Purge terminal runs whose last update is older than this many days
        #[arg(long, conflicts_with = "keep")]
        older_than_days: Option<u64>,

        /// Count-based retention: each benchmark keeps its N newest terminal
        /// runs; older ones are purged. Labeled runs are exempt and consume
        /// no keep slot
        #[arg(long)]
        keep: Option<u64>,

        /// List the runs that would be purged, without deleting anything
        #[arg(long)]
        dry_run: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Export a benchmark scorecard
    Scorecard {
        /// Benchmark run ID
        run_id: String,

        /// Output format: json or markdown
        #[arg(long, default_value = "markdown")]
        format: String,
    },

    /// Run paired ablation arms against one definition (the A/B frame).
    ///
    /// Each `--arm name:key=value[,…]` seeds and executes its own run under
    /// one shared ablation group, sequentially, in-process — arms share the
    /// same definition snapshot and targets so the pairing is apples-to-apples.
    /// Lever keys are the admissible session-override set (loop_posture,
    /// compact_mode, max_history_window, max_tool_output_chars,
    /// reasoning_replay_window, send_reasoning_in_history, system_prompt);
    /// sandbox/approval/hermeticity gates stay benchmark-pinned no matter what
    /// an arm says.
    Ablate {
        /// Benchmark ID
        benchmark: String,
        /// Provider profile to test. Repeat for multiple targets.
        #[arg(long = "agent")]
        agents: Vec<String>,
        /// Arm as `name:key=value[,key=value…]`. Repeatable; at least two.
        #[arg(long = "arm")]
        arm: Vec<String>,
        /// Executions per task cell (1–8); default is the configured count.
        #[arg(long)]
        samples: Option<u32>,
        /// Sampling temperature (0.0–2.0).
        #[arg(long)]
        temperature: Option<f32>,
        /// Per-task turn budget override.
        #[arg(long = "max-turns")]
        max_turns: Option<u32>,
        /// Print raw JSON (group id + arm run ids) instead of the live bars.
        #[arg(long)]
        json: bool,
    },
    /// Pair an ablation group's cells and report the delta (mean, CI, flips).
    AblationResult {
        /// The ablation group id printed by `benchmark ablate`.
        group: String,
        /// Baseline arm name. Omitted: the override-less arm, else an error —
        /// the CLI never guesses between two levered arms.
        #[arg(long)]
        baseline: Option<String>,
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
    /// Cancel a running or queued benchmark run
    Cancel {
        /// Benchmark run ID
        run_id: String,
    },

    /// Set or clear a benchmark run label
    Label {
        /// Benchmark run ID
        run_id: String,

        /// Label text. Omit to clear the label.
        #[arg(long)]
        label: Option<String>,
    },

    /// Run a skill's behavioral scenarios (eval/scenarios.yaml in the
    /// package directory) against configured provider profiles and grade
    /// tool-path + reply assertions from each run's trajectory
    SkillEval {
        /// Skill package directory containing SKILL.md and eval/scenarios.yaml
        path: PathBuf,

        /// Workspace the scenarios run in. Defaults to a fresh temp directory
        /// seeded from the package's eval/fixture tree when present.
        #[arg(long)]
        workspace: Option<PathBuf>,

        /// Provider profile to test. Repeat for multiple targets.
        #[arg(long = "agent")]
        agents: Vec<String>,

        /// Cap on model iterations per scenario run
        #[arg(long)]
        max_turns: Option<i64>,

        /// Print machine-readable JSON verdicts
        #[arg(long)]
        json: bool,
    },

    /// Delete a single benchmark run
    DeleteRun {
        /// Benchmark run ID
        run_id: String,
    },

    /// Re-score stored receipts against the current definitions and report
    /// verdict flips (the calibration audit). A flip means a cell's recorded
    /// verdict no longer matches the current scoring rule — the definition
    /// changed since the run, or the current rule grades that cell wrong.
    AuditReceipts {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Maximum runs to audit
        #[arg(long, default_value_t = 500)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Print every exact expected grading string a benchmark's tasks
    /// score against, classified for contamination-searchability (the
    /// calibration loop's lens-3 audit). Distinctive strings are exact
    /// phrases worth web-searching; execution-graded and numeric strings
    /// are flagged with why they aren't.
    ContaminationCheck {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Classify each task's verdict spread across the measured agents (the
    /// calibration loop's lens-2 dead-weight map): ceiling (all agents pass),
    /// floor (all fail), or discriminating. Harness-error cells are counted
    /// and surfaced — a floor/ceiling built on them is an artifact signal.
    Discrimination {
        /// Filter by benchmark ID (task-id prefix match)
        #[arg(long)]
        benchmark: Option<String>,

        /// Maximum runs to classify
        #[arg(long, default_value_t = 1000)]
        limit: usize,

        /// Per-(task, agent) drill-down instead of the per-task summary —
        /// surfaces role patterns (GLM-only / deepseek-only passes)
        #[arg(long)]
        by_agent: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// List benchmark results with optional scorecards
    Results {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Filter by target agent
        #[arg(long)]
        agent: Option<String>,

        /// Filter by status
        #[arg(long)]
        status: Option<String>,

        /// Maximum runs to fetch
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Include scorecard markdown for each run
        #[arg(long)]
        include_scorecards: bool,

        /// Group runs by benchmark with a per-model pass-rate bar chart
        /// (default for human output). Pass --flat for the legacy table.
        #[arg(long)]
        grouped: bool,

        /// Legacy flat run table. Overrides the grouped default.
        #[arg(long)]
        flat: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Record an operator's verdict on a human-review cell: the mode for
    /// benchmarks whose deliverable a person must look at (a rendered scene, a
    /// layout, a tone). Such a cell runs to completion and stays unscored —
    /// excluded from the run's pass-rate — until this command decides it.
    Review {
        /// Benchmark run id (a unique prefix is enough)
        run_id: String,

        /// Which cell: a task_run_id, its `:task-name` tail, or a task id
        cell: String,

        /// `pass` or `fail`
        verdict: String,

        /// Why — stored with the verdict and rendered in the scorecard
        #[arg(long)]
        note: Option<String>,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn command_benchmark(
    config_path: Option<PathBuf>,
    action: BenchmarkAction,
    assume_yes: bool,
) -> anyhow::Result<()> {
    if let BenchmarkAction::Scaffold {
        output,
        id,
        name,
        tasks,
        overwrite,
    } = action
    {
        if output.exists() && !overwrite {
            anyhow::bail!(
                "{} already exists. Re-run with --overwrite to replace it.",
                output.display()
            );
        }
        let benchmark =
            runtime::benchmarks::starter_benchmark(&id, name.as_deref().unwrap_or(&id), tasks);
        let errors = runtime::benchmarks::validate_definition(&benchmark);
        if !errors.is_empty() {
            anyhow::bail!(
                "Generated invalid benchmark scaffold: {}",
                errors.join("; ")
            );
        }
        if let Some(parent) = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&output, serde_json::to_string_pretty(&benchmark)?)?;
        println!(
            "wrote {} with {} task(s)",
            output.display(),
            benchmark.tasks.len()
        );
        println!("edit prompts, fixtures, allowed_tools, and scoring_rules, then run:");
        println!("  oxagent benchmark create --file {}", output.display());
        return Ok(());
    }

    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();

    match action {
        BenchmarkAction::List { json } => {
            let memory = load_memory(&config).await?;
            let benchmarks = memory.list_benchmarks().await?;
            let value = serde_json::json!({
                "benchmarks": benchmarks,
                "benchmark_count": benchmarks.len(),
            });
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_benchmarks(&value);
            }
        }
        BenchmarkAction::Create {
            template,
            file,
            new_id,
            json,
        } => {
            let benchmark = match (template, file) {
                (Some(template), None) => {
                    match runtime::benchmarks::benchmark_from_template(&template) {
                        Some(benchmark) => benchmark,
                        None => anyhow::bail!("Unknown benchmark template '{}'", template),
                    }
                }
                (None, Some(path)) => {
                    let text = std::fs::read_to_string(&path)?;
                    serde_json::from_str(&text)?
                }
                (None, None) => runtime::benchmarks::default_benchmark(),
                (Some(_), Some(_)) => {
                    anyhow::bail!("Use either --template or --file, not both.")
                }
            };
            // The fork: the same tasks under a new suite id, with the task
            // ids namespaced to it — how the repo's current template is
            // measured beside a stored suite's history.
            let benchmark = match new_id {
                Some(new_id) => {
                    let new_id = new_id.trim();
                    if new_id.is_empty() {
                        anyhow::bail!("--new-id must name the suite the fork is stored as.");
                    }
                    runtime::benchmarks::fork_definition(&benchmark, new_id)
                }
                None => benchmark,
            };
            let errors = runtime::benchmarks::validate_definition(&benchmark);
            if !errors.is_empty() {
                anyhow::bail!("Invalid benchmark definition: {}", errors.join("; "));
            }
            let memory = load_memory(&config).await?;
            memory.upsert_benchmark(benchmark.clone()).await?;
            if json {
                let value = serde_json::json!({ "benchmark": benchmark });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!(
                    "created benchmark {} ({} task(s))",
                    benchmark.benchmark_id,
                    benchmark.tasks.len()
                );
            }
        }
        BenchmarkAction::ImportPier {
            dataset,
            id,
            name,
            tasks_file,
            limit,
            json,
        } => {
            let benchmark =
                import_pier_dataset(&id, &name, &dataset, tasks_file.as_deref(), limit)?;
            let errors = runtime::benchmarks::validate_definition(&benchmark);
            if !errors.is_empty() {
                anyhow::bail!("Invalid benchmark definition: {}", errors.join("; "));
            }
            let memory = load_memory(&config).await?;
            memory.upsert_benchmark(benchmark.clone()).await?;
            if json {
                let value = serde_json::json!({ "benchmark": benchmark });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!(
                    "imported {} Harbor task(s) from {} as benchmark {} — \
                     run it with `--targets pier:<name>` (requires [benchmark.pier])",
                    benchmark.tasks.len(),
                    dataset.display(),
                    benchmark.benchmark_id
                );
            }
        }
        BenchmarkAction::Scaffold { .. } => unreachable!("handled before config load"),
        BenchmarkAction::Authoring { json } => {
            let value = runtime::benchmarks::authoring_metadata();
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_authoring_metadata(&value);
            }
        }
        BenchmarkAction::Run { .. } => {
            run_benchmark_action(&config, &config_manager, action).await?;
        }
        BenchmarkAction::Ablate { .. } => {
            run_benchmark_ablate_action(&config, action).await?;
        }
        BenchmarkAction::AblationResult {
            group,
            baseline,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let outcome = runtime
                .benchmarks()
                .ablation_pair(&group, baseline.as_deref())
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
            } else {
                print_ablation_outcome(&outcome);
            }
        }
        BenchmarkAction::Rerun { .. } => {
            run_benchmark_rerun_action(&config, action).await?;
        }
        BenchmarkAction::Runs {
            benchmark,
            agent,
            status,
            limit,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runs = memory
                .list_benchmark_runs(BenchmarkRunQuery {
                    benchmark_id: benchmark,
                    target_agent: agent,
                    status,
                    limit,
                    offset: 0,
                })
                .await?;
            let value = serde_json::json!({
                "runs": runs,
                "run_count": runs.len(),
            });
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_benchmark_runs(&value);
            }
        }
        BenchmarkAction::Results {
            benchmark,
            agent,
            status,
            limit,
            include_scorecards,
            grouped,
            flat,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let bundle = runtime
                .analytics()
                .results(BenchmarkRunQuery {
                    benchmark_id: benchmark.clone(),
                    target_agent: agent,
                    status,
                    limit,
                    offset: 0,
                })
                .await?;
            let runtime::BenchmarkResults {
                runs,
                benchmarks,
                comparisons,
                has_runs: _has_runs,
            } = bundle;
            let scorecards = if include_scorecards {
                let mut out = Vec::new();
                for run in &runs {
                    // Through the service so old runs get the current honest
                    // rendering (e.g. the n=1 "no confidence interval" caveat).
                    if let Some(scorecard) = runtime
                        .benchmarks()
                        .scorecard(&run.run_id, "markdown")
                        .await?
                    {
                        out.push(scorecard);
                    }
                }
                out
            } else {
                Vec::new()
            };
            if json {
                let value = serde_json::json!({
                    "benchmarks": benchmarks,
                    "benchmark_count": benchmarks.len(),
                    "runs": runs,
                    "run_count": runs.len(),
                    "comparisons": comparisons,
                    "scorecards": scorecards,
                    "scorecard_count": scorecards.len(),
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if flat && !grouped {
                // Legacy flat table (explicit opt-out).
                print_benchmark_runs(&serde_json::json!({
                    "runs": runs,
                    "run_count": runs.len(),
                }));
                if include_scorecards {
                    println!("{} scorecard(s)", scorecards.len());
                }
            } else {
                // Grouped with per-model pass-rate bar chart — the new default.
                print_benchmark_results_grouped(&runs, &benchmarks, &comparisons);
                if include_scorecards {
                    println!("\n{} scorecard(s)", scorecards.len());
                }
            }
        }
        BenchmarkAction::Delete { benchmark } => {
            if !confirm_destructive(
                &format!(
                    "Delete benchmark '{benchmark}' and all of its runs? This cannot be undone."
                ),
                assume_yes,
            ) {
                println!("Cancelled.");
                return Ok(());
            }
            let memory = load_memory(&config).await?;
            memory.delete_benchmark(&benchmark).await?;
            println!("deleted benchmark {benchmark}");
        }
        BenchmarkAction::SkillEval {
            path,
            workspace,
            agents,
            max_turns,
            json,
        } => command_skill_eval(config, path, workspace, agents, max_turns, json).await?,

        BenchmarkAction::DeleteRun { run_id } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
            if !confirm_destructive(
                &format!("Delete run '{run_id}' and its scorecard? This cannot be undone."),
                assume_yes,
            ) {
                println!("Cancelled.");
                return Ok(());
            }
            memory.delete_benchmark_run(&run_id).await?;
            println!("deleted run {run_id}");
        }
        BenchmarkAction::Purge { .. } => {
            run_benchmark_purge_action(&config, assume_yes, action).await?;
        }
        BenchmarkAction::AuditReceipts { .. } => {
            run_benchmark_audit_receipts_action(&config, action).await?;
        }
        BenchmarkAction::ContaminationCheck { benchmark, json } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let mut definitions = runtime.benchmarks().list_definitions().await?;
            if let Some(id) = &benchmark {
                definitions.retain(|definition| &definition.benchmark_id == id);
                if definitions.is_empty() {
                    anyhow::bail!("no benchmark definition '{id}' found");
                }
            }
            if json {
                let payload: Vec<serde_json::Value> = definitions
                    .iter()
                    .map(|definition| {
                        let tasks: Vec<serde_json::Value> = definition
                            .tasks
                            .iter()
                            .map(|task| {
                                serde_json::json!({
                                    "task_id": task.task_id,
                                    "items": runtime::benchmarks::contamination_items(task),
                                })
                            })
                            .collect();
                        serde_json::json!({
                            "benchmark_id": definition.benchmark_id,
                            "version": definition.version,
                            "tasks": tasks,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                print_contamination_check(&definitions);
            }
        }
        BenchmarkAction::Discrimination {
            benchmark,
            limit,
            by_agent,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let bundle = runtime
                .analytics()
                .results(BenchmarkRunQuery {
                    benchmark_id: None,
                    target_agent: None,
                    status: None,
                    limit,
                    offset: 0,
                })
                .await?;
            let mut task_runs: Vec<runtime::memory::BenchmarkTaskRun> = Vec::new();
            for run in &bundle.runs {
                task_runs.extend(run.task_runs.iter().cloned());
            }
            if let Some(id) = &benchmark {
                task_runs.retain(|task_run| task_run.task_id.starts_with(&format!("{id}:")));
                if task_runs.is_empty() {
                    anyhow::bail!("no task cells for benchmark '{id}' found");
                }
            }
            // F8: rows for task_ids the current definitions
            // no longer contain describe pre-replacement history (v3's
            // algorithmic_trace floor read as the current suite's dead
            // weight) — mark them so the operator doesn't recalibrate a
            // ghost. Built-in ids measure against the shipped builders (the
            // stored rows can lag by years — this machine's oxmark-14 row
            // is v3); operator-authored benchmarks measure against their
            // stored rows, which are their only truth.
            let mut current_task_ids = runtime::benchmarks::builtin_task_ids();
            for definition in &bundle.benchmarks {
                if [
                    runtime::benchmarks::OXMARK_14_ID,
                    runtime::benchmarks::SCHEMA_REFACTOR_5_ID,
                    runtime::benchmarks::LONG_HORIZON_AGENTIC_ID,
                    runtime::benchmarks::HARNESS_ABILITIES_ID,
                    runtime::benchmarks::OXHARNESS_6_ID,
                ]
                .contains(&definition.benchmark_id.as_str())
                {
                    continue;
                }
                current_task_ids.extend(definition.tasks.iter().map(|task| task.task_id.clone()));
            }
            if by_agent {
                let map = runtime::benchmarks::discrimination_by_agent_against(
                    &task_runs,
                    &current_task_ids,
                );
                if json {
                    println!("{}", serde_json::to_string_pretty(&map)?);
                } else {
                    print_discrimination_by_agent(&map);
                }
            } else {
                let map =
                    runtime::benchmarks::discrimination_map_against(&task_runs, &current_task_ids);
                if json {
                    println!("{}", serde_json::to_string_pretty(&map)?);
                } else {
                    print_discrimination(&map);
                }
            }
        }
        BenchmarkAction::Cancel { run_id } => {
            // Delegate to the gateway when reachable: only the gateway's
            // scheduler holds the cancel channel for a gateway-owned run, so a
            // direct DB flip here would stop the row but leave the worker
            // running until its next status poll. The gateway handler also
            // falls back to a row flip when it holds no handle, so delegating
            // is never worse than the direct path. The id is resolved locally
            // (prefix match against memory) before the call so the HTTP path
            // takes the canonical id.
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
            if gateway_reachable(&config).await {
                let cancelled =
                    cancel_run_on_gateway(&config, Some(config_manager.path()), &run_id).await?;
                if cancelled {
                    println!("cancelled run {run_id}");
                } else {
                    anyhow::bail!(
                        "Run {run_id} could not be cancelled via the gateway (not running/queued)"
                    );
                }
                return Ok(());
            }

            // In-process fallback: flip the DB row directly.
            match runtime.benchmarks().cancel(&run_id).await? {
                Some(_) => println!("cancelled run {run_id}"),
                None => anyhow::bail!("Benchmark run '{run_id}' not found"),
            }
        }
        BenchmarkAction::Label { run_id, label } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
            match runtime
                .benchmarks()
                .label(&run_id, label.as_deref())
                .await?
            {
                Some(_) => println!("labelled run {run_id}"),
                None => anyhow::bail!("Benchmark run '{run_id}' not found"),
            }
        }
        BenchmarkAction::Scorecard { run_id, format } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
            match format.as_str() {
                "json" => {
                    // Through the service so the summary reflects the live run
                    // document (the stored artifact is finalize-time only).
                    let scorecard = runtime.benchmarks().scorecard(&run_id, "json").await?;
                    match scorecard {
                        Some(scorecard) => {
                            let value = serde_json::json!({
                                "scorecard": scorecard.summary_json,
                                "run": { "run_id": run_id },
                            });
                            println!("{}", serde_json::to_string_pretty(&value)?);
                        }
                        None => anyhow::bail!("Benchmark scorecard '{run_id}' not found"),
                    }
                }
                "markdown" | "md" => {
                    // The service re-renders terminal runs so old scorecards
                    // carry today's honesty policy (e.g. the n=1 "no confidence
                    // interval" caveat), falling back to the stored artifact.
                    let scorecard = runtime.benchmarks().scorecard(&run_id, "markdown").await?;
                    match scorecard {
                        Some(scorecard) => println!("{}", scorecard.content),
                        None => anyhow::bail!("Benchmark scorecard '{run_id}' not found"),
                    }
                }
                other => {
                    anyhow::bail!("Unsupported scorecard format '{other}'. Use json or markdown.")
                }
            }
        }
        BenchmarkAction::Review {
            run_id,
            cell,
            verdict,
            note,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
            let existing = runtime
                .benchmarks()
                .run(&run_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Benchmark run '{run_id}' not found"))?;
            let cell_id = resolve_review_cell(&existing, &cell)?;
            let reviewed = runtime
                .benchmarks()
                .review_task(&run_id, &cell_id, &verdict, note.as_deref())
                .await?
                .ok_or_else(|| anyhow::anyhow!("Benchmark run '{run_id}' not found"))?;
            let pending = runtime::benchmarks::pending_review_count(&reviewed);
            if json {
                let value = serde_json::json!({
                    "run_id": reviewed.run_id,
                    "score": reviewed.score,
                    "passed": reviewed.passed,
                    "failed": reviewed.failed,
                    "pending_review": pending,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!(
                    "recorded {verdict} on {cell_id}: score {:.2} ({} passed, {} failed, \
                     {pending} awaiting review)",
                    reviewed.score, reviewed.passed, reviewed.failed
                );
            }
        }
    }

    Ok(())
}

/// Resolve a reviewer's cell selector for `benchmark review`: an exact
/// `task_run_id`, any unique suffix of one (the CLI prints the `:task-name`
/// tail), or a task id. Ambiguity is an error rather than a guess — a verdict
/// must land on the cell the operator actually looked at.
fn resolve_review_cell(
    run: &runtime::memory::BenchmarkRun,
    selector: &str,
) -> anyhow::Result<String> {
    let matches: Vec<&runtime::memory::BenchmarkTaskRun> = run
        .task_runs
        .iter()
        .filter(|cell| {
            cell.task_run_id == selector
                || cell.task_run_id.ends_with(selector)
                || cell.task_id == selector
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.task_run_id.clone()),
        [] => anyhow::bail!("run {} has no cell matching '{selector}'", run.run_id),
        many => anyhow::bail!(
            "'{selector}' matches {} cells — use the full task_run_id",
            many.len()
        ),
    }
}

/// Ablate a benchmark across arms: resolve the definition, fan the arm out,
/// and score each variant separately so a regression can be attributed to a
/// specific arm rather than to the run.
async fn run_benchmark_ablate_action(
    config: &config::Config,
    action: BenchmarkAction,
) -> anyhow::Result<()> {
    let BenchmarkAction::Ablate {
        benchmark,
        agents,
        arm,
        samples,
        temperature,
        max_turns,
        json,
    } = action
    else {
        unreachable!("run_benchmark_ablate_action dispatches the Ablate variant only")
    };
    if arm.len() < 2 {
        anyhow::bail!("ablate needs at least two --arm specs (a baseline and a treatment)");
    }
    // The arms are seeded `queued` into the shared memory DB, so a
    // live gateway's benchmark worker would drain and execute them
    // concurrently with this in-process loop — doubled spend and
    // racing cell writes on a paid experiment. Refuse rather than
    // race; `benchmark run` makes the same check before delegating.
    if gateway_reachable(config).await {
        anyhow::bail!(
            "A gateway is reachable on this config and shares the memory DB — its \
                 benchmark worker would double-execute the seeded arms. Stop the gateway \
                 (or point -c at an isolated config) before running `benchmark ablate`."
        );
    }
    let arms: Vec<(String, serde_json::Map<String, serde_json::Value>)> = arm
        .iter()
        .map(|spec| parse_ablation_arm(spec))
        .collect::<anyhow::Result<_>>()?;
    let mut names: Vec<&String> = arms.iter().map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    if names.len() != arms.len() {
        anyhow::bail!("arm names must be unique");
    }
    // One runtime builds every arm; arms execute sequentially so the
    // pairing shares one generation, one definition snapshot, one day.
    let runtime = runtime::RuntimeBuilder::new(config.clone())
        .await?
        .build()
        .await?;
    let _ = runtime.benchmarks().recover_abandoned().await;
    if let Err(error) = runtime.recover_startup().await {
        tracing::warn!(%error, "Startup recovery failed; continuing");
    }
    let definition = match runtime.benchmarks().definition(&benchmark).await? {
        Some(d) => d,
        None => {
            let known: Vec<String> = runtime
                .benchmarks()
                .list_definitions()
                .await?
                .into_iter()
                .map(|b| b.benchmark_id)
                .collect();
            anyhow::bail!(
                "Benchmark '{benchmark}' not found{}",
                suggest_similar(&benchmark, &known)
            );
        }
    };
    let pool = runtime.generation().agents.clone();
    let targets = runtime.benchmarks().resolve_targets(&pool, &agents).await?;
    let group_id = uuid::Uuid::new_v4().to_string();
    let mut runs: Vec<(String, runtime::memory::BenchmarkRun)> = Vec::new();
    for (arm_name, overrides) in &arms {
        let mut run = runtime.benchmarks().seed_queued_run(
            &definition,
            targets.clone(),
            temperature,
            samples,
            max_turns,
            None,
            None,
        )?;
        run.metadata["ablation_group_id"] = serde_json::json!(group_id);
        run.metadata["arm_name"] = serde_json::json!(arm_name);
        run.metadata["arm_overrides"] = serde_json::Value::Object(overrides.clone());
        runtime.benchmarks().upsert_run(run.clone()).await?;
        runtime
            .benchmarks()
            .link_ablation(&run.run_id, &group_id, arm_name)
            .await?;
        runs.push((arm_name.clone(), run));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ablation_group_id": group_id,
                "arms": runs
                    .iter()
                    .map(|(name, run)| serde_json::json!({
                        "arm": name,
                        "run_id": run.run_id,
                        "levers": run.metadata.get("arm_overrides"),
                    }))
                    .collect::<Vec<_>>(),
                "hint": format!("oxagent benchmark ablation-result {group_id}"),
            }))?
        );
        return Ok(());
    }
    println!(
        "{} ablation group {} — {} arm(s), {} task(s) × {} target(s), definition v{}",
        style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
        style::paint(nu_ansi_term::Color::Green, &group_id),
        runs.len(),
        definition.tasks.len(),
        targets.len(),
        definition.version,
    );
    for (arm_name, run) in &runs {
        println!(
            "{} arm {} → run {}",
            style::paint(nu_ansi_term::Color::Cyan, "▸"),
            arm_name,
            run.run_id,
        );
        run_benchmark_with_live_bar(
            &runtime,
            definition.clone(),
            run.clone(),
            targets.clone(),
            None,
        )
        .await?;
    }
    println!();
    println!(
        "  {} {}",
        style::dim("$"),
        style::dim(&format!("oxagent benchmark ablation-result {group_id}"))
    );
    Ok(())
}

/// Audit the receipt trail behind a benchmark: which agents ran, what
/// they produced, and how the run scored.
async fn run_benchmark_audit_receipts_action(
    config: &config::Config,
    action: BenchmarkAction,
) -> anyhow::Result<()> {
    let BenchmarkAction::AuditReceipts {
        benchmark,
        limit,
        json,
    } = action
    else {
        unreachable!(
            "run_benchmark_audit_receipts_action dispatches the AuditReceipts variant only"
        )
    };
    let memory = load_memory(config).await?;
    let runtime =
        runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
            .build()
            .await?;
    let bundle = runtime
        .analytics()
        .results(BenchmarkRunQuery {
            benchmark_id: benchmark,
            target_agent: None,
            status: None,
            limit,
            offset: 0,
        })
        .await?;
    let mut audits = Vec::new();
    let mut skipped = 0usize;
    let mut stale_builtin = false;
    for run in &bundle.runs {
        // Only terminal runs carry final verdicts to compare against.
        if !runtime::benchmarks::is_terminal(&run.status) {
            continue;
        }
        // Built-in benchmarks are canonical in code: a stored
        // definition older than the code's (e.g. v3 rows vs v7) would
        // audit against stale rules. Substitute the code definition
        // for built-ins and flag the staleness.
        let code_definition = (run.benchmark_id == runtime::benchmarks::OXMARK_14_ID)
            .then(runtime::benchmarks::default_benchmark);
        let definition = if let Some(code) = &code_definition {
            let stored = bundle
                .benchmarks
                .iter()
                .find(|b| b.benchmark_id == run.benchmark_id);
            if stored.is_some_and(|b| b.version != code.version) {
                stale_builtin = true;
            }
            code
        } else {
            match bundle
                .benchmarks
                .iter()
                .find(|b| b.benchmark_id == run.benchmark_id)
            {
                Some(definition) => definition,
                None => continue,
            }
        };
        for task_run in &run.task_runs {
            let Some(receipt_id) = task_run.receipt_id.as_deref() else {
                continue;
            };
            let Some(receipt) = memory.get_flight_receipt(receipt_id).await? else {
                continue;
            };
            let Some(task) = definition
                .tasks
                .iter()
                .find(|t| t.task_id == task_run.task_id)
            else {
                // The task is absent from the definition (e.g. replaced
                // by a v4 definition) — nothing to re-score against.
                audits.push(runtime::benchmarks::audit::CellAudit {
                    task_id: task_run.task_id.clone(),
                    receipt_id: receipt_id.to_string(),
                    recorded_pass: task_run.passed,
                    current_pass: task_run.passed,
                    current_failure_reason: None,
                    skipped: true,
                    samples_total: task_run
                        .scoring_details
                        .pointer("/samples/count")
                        .and_then(serde_json::Value::as_u64)
                        .map(|n| n.max(1) as usize)
                        .unwrap_or(1),
                    cell_score: task_run.score,
                });
                skipped += 1;
                continue;
            };
            let audit =
                runtime::benchmarks::audit::audit_receipt(&run.run_id, task, task_run, &receipt);
            if audit.skipped {
                skipped += 1;
            }
            audits.push(audit);
        }
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "cells_audited": audits.len(),
                "skipped": skipped,
                "stale_builtin_definition": stale_builtin,
                "cells": audits,
            }))?
        );
    } else {
        print_audit_receipts(&audits, skipped, stale_builtin);
    }
    Ok(())
}

/// Prune retained benchmark history: terminal runs older than a cutoff,
/// and everything beyond each benchmark's keep-N newest.
async fn run_benchmark_purge_action(
    config: &config::Config,
    assume_yes: bool,
    action: BenchmarkAction,
) -> anyhow::Result<()> {
    let BenchmarkAction::Purge {
        older_than_days,
        keep,
        dry_run,
        json,
    } = action
    else {
        unreachable!("run_benchmark_purge_action dispatches the Purge variant only")
    };
    // Hidden benchmark cell sessions accumulate one cluster per run
    // ever executed; this is the operator-facing bulk reclaim. The
    // selection is status-scoped (terminal only — crash recovery
    // re-queues interrupted runs) and exactly one scope applies:
    // age-based (`--older-than-days`) or count-based (`--keep N` —
    // each benchmark keeps its N newest terminal runs); each deletion
    // rides delete-run's audited cascade. clap enforces the
    // exclusivity; exactly-one is enforced here.
    let memory = load_memory(config).await?;
    let (scope_label, candidates) = match (older_than_days, keep) {
        (Some(days), None) => {
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(days as i64)).to_rfc3339();
            (
                format!("older than {days} day(s)"),
                memory.terminal_benchmark_runs_before(&cutoff).await?,
            )
        }
        (None, Some(keep)) => (
            format!("beyond each benchmark's {keep} newest"),
            memory
                .terminal_benchmark_runs_beyond_keep(keep as usize)
                .await?,
        ),
        _ => {
            println!("specify exactly one of --older-than-days or --keep.");
            return Ok(());
        }
    };
    if dry_run {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    // Flat ids (the established shape) plus the
                    // run -> benchmark pairing for grouping.
                    "would_purge": candidates
                        .iter()
                        .map(|candidate| candidate.run_id.clone())
                        .collect::<Vec<_>>(),
                    "candidates": candidates,
                    "count": candidates.len(),
                }))?
            );
        } else {
            println!(
                "{} terminal run(s) {scope_label} would be purged:",
                candidates.len()
            );
            for candidate in &candidates {
                println!("  {} ({})", candidate.run_id, candidate.benchmark_id);
            }
        }
        return Ok(());
    }
    if candidates.is_empty() {
        println!("no terminal runs {scope_label} to purge.");
        return Ok(());
    }
    if !confirm_destructive(
        &format!(
            "Delete {} terminal benchmark run(s) {scope_label}, \
             with their scorecards and hidden cell sessions? This cannot be undone.",
            candidates.len()
        ),
        assume_yes,
    ) {
        println!("Cancelled.");
        return Ok(());
    }
    let mut purged = Vec::with_capacity(candidates.len());
    for candidate in &candidates {
        memory.delete_benchmark_run(&candidate.run_id).await?;
        purged.push(candidate.run_id.clone());
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "purged": purged,
                "candidates": candidates,
                "count": purged.len(),
            }))?
        );
    } else {
        println!("purged {} terminal run(s).", purged.len());
    }
    Ok(())
}

/// Re-run a completed or failed benchmark: reconcile abandoned runs, claim
/// the same slot the original run held, and execute through the same
/// runtime-owned path the first run took.
async fn run_benchmark_rerun_action(
    config: &config::Config,
    action: BenchmarkAction,
) -> anyhow::Result<()> {
    let BenchmarkAction::Rerun {
        run_id,
        in_process,
        detach,
        watch,
        json,
    } = action
    else {
        unreachable!("run_benchmark_rerun_action dispatches the Rerun variant only")
    };
    let runtime = runtime::RuntimeBuilder::new(config.clone())
        .await?
        .build()
        .await?;
    // Requeue abandoned runs + release stale leases before claiming a slot.
    let _ = runtime.benchmarks().recover_abandoned().await;
    // Full startup sweep (interrupted agent/swarm/router runs, wedged
    // worker states) — same reconciliation the gateway runs at startup.
    if let Err(error) = runtime.recover_startup().await {
        tracing::warn!(%error, "Startup recovery failed; continuing");
    }
    let run_id = runtime.benchmarks().resolve_run_id(&run_id).await?;
    let prior = runtime
        .benchmarks()
        .run(&run_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Benchmark run '{run_id}' not found"))?;
    let definition = runtime
        .benchmarks()
        .definition(&prior.benchmark_id)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Benchmark '{}' for run {run_id} not found",
                prior.benchmark_id
            )
        })?;
    // F-04 rerun fidelity: the prior run executed definition vN; if the
    // live definition has since been re-versioned, rerunning would
    // silently measure a different benchmark — refuse instead.
    if let Some(reason) =
        rerun_fidelity_error(&run_id, prior.definition_version, definition.version)
    {
        anyhow::bail!(reason);
    }
    // Re-use the prior run's targets (and temperature/max_turns overrides, if any).
    let targets = prior.target_agents.clone();
    let temperature = prior
        .metadata
        .get("temperature")
        .and_then(|value| value.as_f64())
        .map(|value| value as f32);
    let max_turns = prior
        .metadata
        .get("max_turns")
        .and_then(|value| value.as_u64())
        .map(|value| value as u32);
    // A rerun must keep the original measurement protocol: the prior
    // run's per-cell sample count (absent metadata = the default 1).
    let samples = prior
        .metadata
        .get("samples")
        .and_then(|value| value.as_u64())
        .map(|value| value as u32);
    // A rerun re-uses the fan-out the prior run recorded, so its wall-clock
    // numbers stay comparable to the run it repeats. Absent metadata means the
    // prior run inherited the definition/config default — and so does this one.
    let cell_concurrency = prior
        .metadata
        .get("cell_concurrency")
        .and_then(|value| value.as_u64())
        .map(|value| value as u32);
    if !in_process && !gateway_reachable(config).await {
        anyhow::bail!(
            "Gateway is not reachable. Start it first, or pass --in-process to run locally."
        );
    }
    let run = runtime.benchmarks().seed_queued_run(
        &definition,
        targets.clone(),
        temperature,
        samples,
        max_turns,
        None,
        cell_concurrency,
    )?;
    let new_run_id = run.run_id.clone();
    let total = definition.tasks.len() * targets.len();
    runtime.benchmarks().upsert_run(run.clone()).await?;

    // Default: delegate to a running gateway. The gateway's benchmark
    // worker drains queued runs from the shared DB on its poll loop
    // (≈2s), so the row we just seeded is picked up without an HTTP
    // round trip — execution is owned by the gateway from here, which
    // means the run survives CLI exit and its cancel path is reachable
    // through the gateway's scheduler. Mirrors `run`'s delegation.
    if !in_process {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "run": run,
                    "replayed_from": run_id,
                    "benchmark": definition,
                    "delegated": true,
                }))?
            );
        } else {
            println!(
                "{} rerun of {} → run {} queued on the gateway — executing in the background",
                style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
                style::paint(nu_ansi_term::Color::DarkGray, &run_id),
                style::paint(nu_ansi_term::Color::Green, &new_run_id),
            );
            println!();
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark runs             # watch progress")
            );
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark scorecard <id>   # final scorecard")
            );
        }
        return Ok(());
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "run": run,
                "replayed_from": run_id,
                "benchmark": definition,
            }))?
        );
    } else {
        println!(
            "{} rerun of {} → new run {} ({} task{} × {} target{})",
            style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
            style::paint(nu_ansi_term::Color::DarkGray, &run_id),
            style::paint(nu_ansi_term::Color::Green, &new_run_id),
            total,
            if total == 1 { "" } else { "s" },
            targets.len(),
            if targets.len() == 1 { "" } else { "s" },
        );
    }

    if detach && !watch {
        let handle = runtime
            .spawn_benchmark_run(definition, run, targets, temperature)
            .await;
        install_benchmark_cancel_handler(handle.cancellation(), &new_run_id);
        print_detached_summary(&new_run_id, total);
        if let Ok(Err(error)) = handle.join().await {
            error!(error = %error, "detached benchmark run task failed to complete");
        }
    } else {
        run_benchmark_with_live_bar(&runtime, definition, run, targets, temperature).await?;
    }
    Ok(())
}

/// The `benchmark run` action: three modes behind one verb — background
/// delegation (ensure a gateway, hand the run off), gateway delegation
/// (fire-and-forget into the worker queue), and local execution (this
/// process becomes a one-shot orchestrator with a live progress bar).
async fn run_benchmark_action(
    config: &config::Config,
    config_manager: &ConfigManager,
    action: BenchmarkAction,
) -> anyhow::Result<()> {
    let BenchmarkAction::Run {
        benchmark,
        agents,
        in_process,
        detach,
        watch,
        background,
        json,
        max_turns,
        samples,
        temperature,
        cell_concurrency,
    } = action
    else {
        unreachable!("run_benchmark_action dispatches the Run variant only")
    };
    // ---background flag: ensure a gateway is available, start one if
    // needed, then delegate the run. The run survives CLI exit.
    if background {
        if !gateway_reachable(config).await {
            eprintln!(
                "{} Starting managed gateway for background benchmark run...",
                style::paint(nu_ansi_term::Color::Cyan, "▸")
            );
            let _ = gateway_lifecycle::start_managed_gateway(config, config_manager.path()).await?;
            // Banner already printed by start_managed_gateway; proceed.
        }
        let payload = post_run_to_gateway(
            config,
            Some(config_manager.path()),
            &benchmark,
            &agents,
            max_turns,
            samples,
            temperature,
            cell_concurrency,
        )
        .await?;
        let run_id = payload
            .pointer("/run/run_id")
            .and_then(|v| v.as_str())
            .unwrap_or("<unknown>")
            .to_string();
        if json {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            println!(
                "{} run {} queued on the gateway — executing in the background",
                style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
                style::paint(nu_ansi_term::Color::Green, &run_id),
            );
            println!();
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark runs       # watch progress")
            );
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark scorecard <id>   # final scorecard")
            );
        }
        return Ok(());
    }

    // Default: delegate to a running gateway (fire-and-forget). The
    // gateway's benchmark worker drains the queue and executes; this
    // command returns immediately with the queued run id.
    if !in_process {
        if !gateway_reachable(config).await {
            anyhow::bail!(
                "Gateway is not reachable. Start it first, or pass --in-process to run locally."
            );
        }
        let payload = post_run_to_gateway(
            config,
            Some(config_manager.path()),
            &benchmark,
            &agents,
            max_turns,
            samples,
            temperature,
            cell_concurrency,
        )
        .await?;
        let run_id = payload
            .pointer("/run/run_id")
            .and_then(|v| v.as_str())
            .unwrap_or("<unknown>")
            .to_string();
        if json {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            println!(
                "{} run {} queued on the gateway — executing in the background",
                style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
                style::paint(nu_ansi_term::Color::Green, &run_id),
            );
            println!();
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark runs       # watch progress")
            );
            println!(
                "  {} {}",
                style::dim("$"),
                style::dim("oxagent benchmark scorecard <id>   # final scorecard")
            );
        }
        return Ok(());
    }

    // Explicit local execution. The CLI becomes a one-shot
    // orchestrator using the same runtime-owned execution path as the
    // gateway worker, driven inline with a live progress bar.
    let runtime = runtime::RuntimeBuilder::new(config.clone())
        .await?
        .build()
        .await?;
    // Requeue any runs abandoned by a prior crashed/killed CLI process
    // and release their stale leases before we claim a slot, so this
    // run's acquire() isn't blocked by a dead predecessor's lease. The
    // Ctrl-C handler now cancels in-process runs cleanly; this sweep is
    // the backstop for SIGKILL/laptop-closed.
    let _ = runtime.benchmarks().recover_abandoned().await;
    // Full startup sweep (interrupted agent/swarm/router runs, wedged
    // worker states) — the same reconciliation the gateway runs. A
    // killed CLI benchmark can leave a session worker `running` forever
    // otherwise.
    if let Err(error) = runtime.recover_startup().await {
        tracing::warn!(%error, "Startup recovery failed; continuing");
    }
    let pool = runtime.generation().agents.clone();
    let definition = match runtime.benchmarks().definition(&benchmark).await? {
        Some(d) => d,
        None => {
            // Offer close matches so a typo recovers fast.
            let known: Vec<String> = runtime
                .benchmarks()
                .list_definitions()
                .await?
                .into_iter()
                .map(|b| b.benchmark_id)
                .collect();
            anyhow::bail!(
                "Benchmark '{benchmark}' not found{}",
                suggest_similar(&benchmark, &known)
            );
        }
    };
    let targets = runtime.benchmarks().resolve_targets(&pool, &agents).await?;
    let run = runtime.benchmarks().seed_queued_run(
        &definition,
        targets.clone(),
        temperature,
        samples,
        max_turns,
        None,
        cell_concurrency,
    )?;
    let run_id = run.run_id.clone();
    let total = definition.tasks.len() * targets.len();
    runtime.benchmarks().upsert_run(run.clone()).await?;

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "run": run,
                "benchmark": definition,
            }))?
        );
    } else {
        println!(
            "{} run {} started (in-process) — {} task{} × {} target{}",
            style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
            style::paint(nu_ansi_term::Color::Green, &run_id),
            total,
            if total == 1 { "" } else { "s" },
            targets.len(),
            if targets.len() == 1 { "" } else { "s" },
        );
    }

    if detach && !watch {
        // Spawn and return; the background task keeps the process alive
        // until the run finishes (Ctrl+C cancels). No live bar.
        let handle = runtime
            .spawn_benchmark_run(definition, run, targets, None)
            .await;
        install_benchmark_cancel_handler(handle.cancellation(), &run_id);
        print_detached_summary(&run_id, total);
        if let Ok(Err(error)) = handle.join().await {
            error!(error = %error, "detached benchmark run task failed to complete");
        }
    } else {
        run_benchmark_with_live_bar(&runtime, definition, run, targets, None).await?;
    };

    Ok(())
}

/// Install a Ctrl-C handler for an in-process benchmark run.
///
/// The first Ctrl-C signals cancellation through the scheduler (the runner
/// polls the cancel flag between tasks and exits cleanly, releasing its lease
/// and marking the run terminal). A second Ctrl-C force-exits — the standard
/// "press again to kill" escape hatch for a genuinely stuck run.
///
/// Without this, Ctrl-C on an in-process run kills the process mid-flight:
/// the run row stays "running", the lease holds the concurrency slot for its
/// full TTL (blocking any gateway/CLI run sharing the DB), and nothing
/// self-heals until the abandoned-run sweep.
fn install_benchmark_cancel_handler(cancellation: runtime::BenchmarkCancellation, run_id: &str) {
    let run_id = run_id.to_string();
    tokio::spawn(async move {
        // First Ctrl-C: cancel the run gracefully.
        if tokio::signal::ctrl_c().await.is_ok() {
            let cancelled = cancellation.cancel().await;
            if cancelled {
                eprintln!(
                    "\n{} Ctrl-C received — cancelling run {run_id} (press again to force quit)",
                    style::paint(nu_ansi_term::Color::Yellow, "⚠")
                );
            } else {
                eprintln!(
                    "\n{} Ctrl-C received — run already finished",
                    style::paint(nu_ansi_term::Color::Yellow, "⚠")
                );
                return;
            }
        }
        // Second Ctrl-C: force-exit. The run's lease expires at TTL and the
        // abandoned-run sweep requeues it.
        let _ = tokio::signal::ctrl_c().await;
        eprintln!(
            "\n{} Force-quitting; run {run_id} will be requeued by the abandoned-run sweep.",
            style::paint_bold(nu_ansi_term::Color::Red, "✗")
        );
        std::process::exit(130);
    });
}

/// Run a benchmark in-process while showing a live progress bar that polls
/// memory (not HTTP) for state. The run executes on a background tokio task
/// (runtime-owned benchmark handle); this function renders progress until the
/// task completes, then prints the markdown scorecard. Errors from the run
/// surface after the bar is torn down.
async fn run_benchmark_with_live_bar(
    runtime: &runtime::OxAgentRuntime,
    definition: runtime::memory::BenchmarkDefinition,
    run: runtime::memory::BenchmarkRun,
    targets: Vec<String>,
    temperature: Option<f32>,
) -> anyhow::Result<()> {
    use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
    use nu_ansi_term::Color as C;

    let run_id = run.run_id.clone();

    // Runtime owns the scheduler and pinned generation. The runner persists
    // state to SQLite after every task, so the bar can poll the DB for live progress.
    let handle = runtime
        .spawn_benchmark_run(definition, run, targets, temperature)
        .await;
    install_benchmark_cancel_handler(handle.cancellation(), &run_id);

    let tty = style::color_enabled();
    let multi = MultiProgress::new();
    let draw_target = if tty {
        ProgressDrawTarget::stderr()
    } else {
        ProgressDrawTarget::hidden()
    };
    multi.set_draw_target(draw_target);

    let header = multi.add(ProgressBar::new(0));
    header.set_style(
        ProgressStyle::with_template("{msg}")
            .expect("static template string is valid")
            .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"),
    );

    let bar = multi.add(ProgressBar::new(0));
    bar.set_style(
        ProgressStyle::with_template("{bar:30.cyan/dim} {pos}/{len} {msg}")
            .expect("static template string is valid")
            .progress_chars("█▓░"),
    );
    bar.enable_steady_tick(std::time::Duration::from_millis(500));

    let poll = std::time::Duration::from_millis(750);

    // Render loop: poll memory until the run reaches a terminal status or the
    // background task exits (whichever comes first).
    loop {
        let snapshot = runtime.benchmarks().run(&run_id).await?;

        if let Some(run) = &snapshot {
            let status = run.status.as_str();
            let passed = run.passed;
            let failed = run.failed;
            let scored = run.task_runs.len() as u64;
            let total = run
                .metadata
                .get("task_count")
                .and_then(|value| value.as_u64())
                .or_else(|| {
                    run.metadata
                        .get("total_task_slots")
                        .and_then(|v| v.as_u64())
                })
                .unwrap_or(scored)
                .max(scored);
            let current_index = run
                .metadata
                .get("current_task_index")
                .and_then(|v| v.as_u64());
            let current_name = run
                .metadata
                .get("current_task_name")
                .and_then(|v| v.as_str());
            let current_target = run.metadata.get("current_target").and_then(|v| v.as_str());

            if bar.length().unwrap_or(0) != total {
                bar.set_length(total);
            }

            let durations_ms: Vec<i64> = run
                .task_runs
                .iter()
                .filter_map(|tr| tr.duration_ms)
                .collect();
            let eta = style::estimate_remaining(&durations_ms, total, scored);
            let eta_text = eta
                .as_ref()
                .map(|d| style::human_duration(*d))
                .unwrap_or_else(|| "—".to_string());

            let now_running = match (current_index, current_name, current_target) {
                (Some(idx), Some(name), Some(target)) => format!(
                    "{} {}/{} {} {}",
                    style::paint_bold(C::Cyan, "running"),
                    idx,
                    total,
                    style::paint(C::Yellow, name),
                    style::dim(&format!("→ {target}")),
                ),
                _ if status == "queued" => {
                    style::paint_bold(C::Yellow, "queued — waiting for a slot")
                }
                _ => style::paint_bold(C::Cyan, "finalizing"),
            };
            header.set_message(now_running);

            bar.set_position(scored);
            bar.set_message(format!(
                "{} {} · {} {} · {}",
                style::paint(C::Green, &format!("{passed} passed")),
                style::dim("·"),
                style::paint(
                    if failed > 0 { C::Red } else { C::DarkGray },
                    &format!("{failed} failed")
                ),
                style::dim("·"),
                style::dim(&format!("~{eta_text} left")),
            ));

            if matches!(status, "complete" | "partial" | "failed" | "cancelled") {
                break;
            }
        }

        // If the background task has already finished, stop polling regardless
        // of status — its error (if any) is reported below.
        if handle.is_finished() {
            break;
        }
        tokio::time::sleep(poll).await;
    }

    header.finish_and_clear();
    bar.finish_and_clear();
    if tty {
        eprintln!();
    }

    // Await the task to surface any execution error.
    handle.join().await??;

    // Print the finalized scorecard straight from memory.
    if let Some(scorecard) = runtime.benchmarks().scorecard(&run_id, "markdown").await? {
        println!("{}", scorecard.content);
    }
    Ok(())
}

/// F-04 rerun fidelity: a rerun must measure the same benchmark the prior
/// run measured. When the live definition's version differs from the version
/// the prior run executed (stamped at seed time, schema v42), rerunning would
/// silently measure a different benchmark — this returns the refusal message.
/// `None` when the versions agree or the prior run predates the stamp.
pub(crate) fn rerun_fidelity_error(
    run_id: &str,
    prior_version: Option<i64>,
    live_version: i64,
) -> Option<String> {
    match prior_version {
    Some(prior) if prior != live_version => Some(format!(
        "The definition changed since run {run_id} (v{prior} → v{live_version}) — a rerun would measure a different benchmark. Use `benchmark run` against the current definition instead."
    )),
    _ => None,
}
}

/// Parse one `--arm name:key=value[,…]` spec into (arm name, override map
/// keyed by full `oxagent.*` session-override key). Values are typed per
/// lever: posture/system_prompt are strings, booleans must parse as
/// true/false, the numeric levers accept non-negative integers. Everything
/// else fails at authoring time — a typo'd arm must not burn a paid run to
/// discover it was ignored.
fn parse_ablation_arm(
    spec: &str,
) -> anyhow::Result<(String, serde_json::Map<String, serde_json::Value>)> {
    let (name, levers) = spec.split_once(':').ok_or_else(|| {
        anyhow::anyhow!("--arm expects name:key=value[,key=value…] — got '{spec}'")
    })?;
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("arm name '{name}' must be non-empty ascii letters/digits/-/_");
    }
    let mut map = serde_json::Map::new();
    for pair in levers
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--arm lever '{pair}' must be key=value"))?;
        let key = key.trim();
        let value = value.trim();
        let full = shared::types::ablation_arm_key(key).ok_or_else(|| {
            anyhow::anyhow!(
                "'{key}' is not an admissible ablation lever (allowed: {})",
                shared::types::ABLATION_ARM_LEVERS
                    .iter()
                    .map(|(short, _)| *short)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        if value.is_empty() {
            anyhow::bail!("lever '{key}' needs a value");
        }
        let json = if full == shared::types::LOOP_POSTURE_OVERRIDE_KEY {
            serde_json::from_value::<config::Posture>(serde_json::Value::String(value.to_string()))
                .map_err(|error| anyhow::anyhow!("invalid posture '{value}': {error}"))?;
            serde_json::Value::String(value.to_string())
        } else if full == shared::types::SYSTEM_PROMPT_OVERRIDE_KEY {
            serde_json::Value::String(value.to_string())
        } else if full == shared::types::COMPACT_MODE_OVERRIDE_KEY
            || full == shared::types::SEND_REASONING_OVERRIDE_KEY
        {
            serde_json::Value::Bool(
                value
                    .parse::<bool>()
                    .map_err(|_| anyhow::anyhow!("'{key}' wants true|false, got '{value}'"))?,
            )
        } else {
            let number: u64 = value.parse().map_err(|_| {
                anyhow::anyhow!("'{key}' wants a non-negative integer, got '{value}'")
            })?;
            // The accessors floor these levers (below-floor reads fall back
            // to the default silently), so an out-of-range arm value would
            // seed a paid run whose lever never applies — reject at
            // authoring time, matching the runtime's own floors.
            if full == shared::types::MAX_HISTORY_WINDOW_OVERRIDE_KEY && number < 1 {
                anyhow::bail!("'{key}' must be >= 1 — below that the runtime ignores the lever");
            }
            if full == shared::types::MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY && number < 128 {
                anyhow::bail!("'{key}' must be >= 128 — below that the runtime ignores the lever");
            }
            serde_json::json!(number)
        };
        map.insert(full.to_string(), json);
    }
    Ok((name.to_string(), map))
}

/// Prose rendering for `ablation-result`: the pairing header, the cell-delta
/// table, the paired-bootstrap stats, and the verdict sentence.
fn print_ablation_outcome<T: serde::Serialize>(outcome: &T) {
    let value = match serde_json::to_value(outcome) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("failed to render ablation outcome: {error}");
            return;
        }
    };
    let str_of = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string()
    };
    let version = value.get("definition_version").and_then(|v| v.as_i64());
    let report = value.get("report");
    println!(
        "{} Ablation {} — {} (baseline) vs {}",
        style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
        str_of("group_id"),
        str_of("baseline_arm"),
        str_of("arm_name"),
    );
    match version {
        Some(version) => println!("  Definition version: v{version} (matched on both arms)"),
        None => println!("  Definition version: unstamped on both arms (checked equal)"),
    }
    let Some(report) = report else {
        println!("  (no report payload)");
        return;
    };
    let num = |value: &serde_json::Value, key: &str| {
        value.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)
    };
    let usize_of =
        |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
    println!(
        "  Cells: {} paired · {} unpaired baseline · {} unpaired arm",
        usize_of(report, "paired_cells"),
        usize_of(report, "unpaired_baseline"),
        usize_of(report, "unpaired_arm"),
    );
    println!();
    println!(
        "  {:<20} {:<26} {:>7} {:>7} {:>8}",
        "Target", "Task", "Base", "Arm", "Δ"
    );
    if let Some(pairs) = report.get("pairs").and_then(|v| v.as_array()) {
        for pair in pairs {
            let target = pair
                .get("target_agent")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let task = pair.get("task_id").and_then(|v| v.as_str()).unwrap_or("?");
            let base = pair
                .get("baseline_passed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let arm_passed = pair
                .get("arm_passed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            println!(
                "  {:<20} {:<26} {:>7} {:>7} {:+8.3}",
                target,
                task,
                if base { "pass" } else { "fail" },
                if arm_passed { "pass" } else { "fail" },
                num(pair, "delta"),
            );
        }
    }
    println!();
    let paired = usize_of(report, "paired_cells");
    if paired >= 2 {
        println!(
            "  Mean Δ {:+.3} · 95% CI [{:+.3}, {:+.3}] (paired bootstrap, B=2000, {} pairs)",
            num(report, "mean_delta"),
            num(report, "ci_low"),
            num(report, "ci_high"),
            paired,
        );
    } else {
        println!(
            "  Mean Δ {:+.3} · single pair — point estimate, no interval",
            num(report, "mean_delta"),
        );
    }
    println!(
        "  Verdict flips: {} gained, {} lost (baseline passes: {} → arm passes: {})",
        usize_of(report, "gained"),
        usize_of(report, "lost"),
        usize_of(report, "baseline_passes"),
        usize_of(report, "arm_passes"),
    );
    let excludes_zero = report
        .get("excludes_zero")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if excludes_zero {
        println!(
            "  → CI excludes 0: the lever moved the metric at 95% ({} pairs)",
            paired
        );
    } else if paired < 2 {
        println!("  → too few pairs for an interval — no effect claim either way");
    } else {
        println!("  → CI includes 0: no detectable effect at this sample size");
    }
}

/// `benchmark skill-eval` — run a skill's behavioral scenarios against
/// configured provider profiles and grade deterministic assertions from each
/// run's trajectory. The scenario format and grader live in
/// `benchmarks::skill_eval` (pure, independently tested); this handler owns
/// the live execution: runtime construction, per-scenario sessions, and
/// trajectory-to-evidence mapping.
async fn command_skill_eval(
    config: Config,
    path: PathBuf,
    workspace: Option<PathBuf>,
    agents: Vec<String>,
    max_turns: Option<i64>,
    json: bool,
) -> anyhow::Result<()> {
    if !path.join("SKILL.md").is_file() {
        anyhow::bail!(
            "{} is not a skill package directory (no SKILL.md)",
            path.display()
        );
    }
    let eval = runtime::benchmarks::skill_eval::load_scenarios_from_package(&path)
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    let targets: Vec<Option<String>> = if agents.is_empty() {
        vec![None]
    } else {
        agents.into_iter().map(Some).collect()
    };

    // Explicit workspace = shared, caller-owned state across scenarios.
    // Default = a fresh temp directory seeded from the package's
    // eval/fixture tree, held until the run finishes.
    let temp_workspace;
    let workspace = match workspace {
        Some(dir) => {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("creating workspace {}", dir.display()))?;
            dir
        }
        None => {
            temp_workspace = tempfile::tempdir().context("creating the eval workspace")?;
            runtime::benchmarks::skill_eval::copy_package_fixture(&path, temp_workspace.path())
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            temp_workspace.path().to_path_buf()
        }
    };

    let mut config = config;
    config.agent.workspace = workspace.clone();
    // A scenario run has nobody to approve a gate: unattended, always.
    config.security.approval_policy = ApprovalPolicy::Unattended;
    if let Some(turns) = max_turns {
        if turns == 0 {
            anyhow::bail!("--max-turns must be at least 1");
        }
        config.agent.max_iterations = turns as usize;
        for profile in config.multi_agent.agents.values_mut() {
            profile.behavior.max_iterations = turns as usize;
        }
    }
    config
        .validate()
        .map_err(|error| anyhow::anyhow!("eval config invalid: {error}"))?;

    let runtime = runtime::RuntimeBuilder::new(config.clone())
        .await?
        .build()
        .await?;

    let mut verdicts: Vec<(String, runtime::benchmarks::skill_eval::ScenarioVerdict)> = Vec::new();
    for target in &targets {
        for scenario in &eval.scenarios {
            let session_id = Uuid::new_v4().to_string();
            runtime
                .sessions()
                .create(&session_id, None, crate::run::RUN_CHANNEL)
                .await
                .context("creating the scenario session")?;
            runtime
                .sessions()
                .set_project(&session_id, Some(&workspace.display().to_string()))
                .await
                .context("stamping the scenario project root")?;

            let generation = runtime.generation();
            let agents_pool = generation.agents.clone();
            let bindings = crate::agent::cli_run_bindings(
                &generation,
                &session_id,
                runtime.approvals().session_grants(&session_id),
                None,
                // The forced Unattended above must be the dial the tool gates
                // see — nothing answers a floater in a headless driver.
                Some(config.security.approval_policy),
            );
            let emitter = runtime::agent::ActivityEmitter::new(
                crate::run::headless_sink(),
                runtime::agent::ActivityContext {
                    session_id: std::sync::Arc::from(session_id.as_str()),
                    run_id: std::sync::Arc::from(bindings.run_id.as_str()),
                    parent_session_id: None,
                    swarm: None,
                },
            );

            let result = agents_pool
                .run_to_trajectory(
                    session_id.clone(),
                    &scenario.message,
                    crate::run::RUN_CHANNEL,
                    None,
                    target.as_deref(),
                    emitter,
                    bindings,
                )
                .await;
            let (run_error, evidence) = match result {
                Ok((_, trajectory)) => {
                    let executed_tools = trajectory
                        .steps
                        .iter()
                        .flat_map(|step| step.tool_calls.iter().map(|call| call.name.clone()))
                        .collect();
                    (
                        None,
                        runtime::benchmarks::skill_eval::SkillEvalEvidence {
                            executed_tools,
                            final_reply: trajectory.final_response.clone(),
                        },
                    )
                }
                Err(error) => (
                    Some(error),
                    runtime::benchmarks::skill_eval::SkillEvalEvidence {
                        executed_tools: Vec::new(),
                        final_reply: None,
                    },
                ),
            };
            let mut verdict = runtime::benchmarks::skill_eval::grade_scenario(scenario, &evidence);
            if let Some(error) = run_error {
                verdict.failures.push(format!(
                    "the run failed before producing a verdict: {error}"
                ));
                verdict.passed = false;
            }
            let label = match target {
                Some(target) => format!("{target}/{}", verdict.name),
                None => verdict.name.clone(),
            };
            verdicts.push((label, verdict));
        }
    }

    if json {
        let rows: Vec<serde_json::Value> = verdicts
            .iter()
            .map(|(label, verdict)| {
                serde_json::json!({
                    "scenario": label,
                    "passed": verdict.passed,
                    "failures": verdict.failures,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        for (label, verdict) in &verdicts {
            if verdict.passed {
                println!(
                    "{} {label}",
                    style::paint(nu_ansi_term::Color::Green, "PASS")
                );
            } else {
                println!("{} {label}", style::paint(nu_ansi_term::Color::Red, "FAIL"));
                for failure in &verdict.failures {
                    println!("      {failure}");
                }
            }
        }
        let passed = verdicts.iter().filter(|(_, v)| v.passed).count();
        println!(
            "\n{} scenario(s) passed, {} failed",
            passed,
            verdicts.len() - passed
        );
    }

    let failed = verdicts.iter().filter(|(_, v)| !v.passed).count();
    if failed > 0 {
        anyhow::bail!(
            "{failed} of {} skill-eval scenario(s) failed",
            verdicts.len()
        );
    }
    Ok(())
}

/// Build a benchmark definition from a Harbor/Pier dataset: one subdirectory
/// per task carrying `task.toml` (metadata + agent timeout) and
/// `instruction.md` (the prompt). Tasks become `external` cells — no host
/// workspace, no host verification; scoring rides the harness verifier's
/// reward through the `external_reward` rule, and execution happens only on
/// `pier:<name>` targets. A recorded subset (`tasks_file`: one task-directory
/// name per line) imports exactly those directories in file order — the
/// ordinal sequence a recorded run's protocol pins.
pub(crate) fn import_pier_dataset(
    benchmark_id: &str,
    name: &str,
    dataset: &Path,
    tasks_file: Option<&Path>,
    limit: Option<usize>,
) -> anyhow::Result<runtime::memory::BenchmarkDefinition> {
    let task_dirs: Vec<std::path::PathBuf> = match tasks_file {
        Some(file) => {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("failed to read tasks file {}", file.display()))?;
            let dirs: Vec<std::path::PathBuf> = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(|name| dataset.join(name))
                .collect();
            anyhow::ensure!(
                !dirs.is_empty(),
                "tasks file {} lists no task directories",
                file.display()
            );
            for dir in &dirs {
                anyhow::ensure!(
                    dir.join("task.toml").is_file(),
                    "task '{}' not found in dataset {} (no task.toml)",
                    dir.display(),
                    dataset.display()
                );
            }
            dirs
        }
        None => {
            let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(dataset)
                .with_context(|| format!("failed to read dataset dir {}", dataset.display()))?
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir() && path.join("task.toml").is_file())
                .collect();
            dirs.sort();
            anyhow::ensure!(
                !dirs.is_empty(),
                "no Harbor tasks found in {} (expected subdirectories with task.toml)",
                dataset.display()
            );
            if let Some(limit) = limit {
                dirs.truncate(limit);
            }
            dirs
        }
    };
    let now = chrono::Utc::now();
    let mut tasks = Vec::with_capacity(task_dirs.len());
    for (ordinal, dir) in task_dirs.iter().enumerate() {
        let task_dir_name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| anyhow::anyhow!("task dir {} has no utf-8 name", dir.display()))?
            .to_string();
        // External fixture_refs carry the benchmark id as their first segment
        // so the Pier invoker resolves the task directory through
        // [benchmark.pier.datasets] instead of the single default root — the
        // key must equal the import `--id`.
        let fixture_ref = format!("{benchmark_id}/{task_dir_name}");
        let task_toml = dir.join("task.toml");
        let raw = std::fs::read_to_string(&task_toml)
            .with_context(|| format!("failed to read {}", task_toml.display()))?;
        let parsed: PierTaskToml = toml::from_str(&raw)
            .with_context(|| format!("failed to parse {}", task_toml.display()))?;
        let prompt = std::fs::read_to_string(dir.join("instruction.md"))
            .with_context(|| format!("failed to read {}", dir.join("instruction.md").display()))?;
        anyhow::ensure!(
            !prompt.trim().is_empty(),
            "{} has an empty instruction.md",
            dir.display()
        );
        let metadata = parsed.metadata.unwrap_or_default();
        let task_id = if metadata.task_id.trim().is_empty() {
            task_dir_name.clone()
        } else {
            metadata.task_id
        };
        tasks.push(runtime::memory::BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
            task_id,
            benchmark_id: benchmark_id.to_string(),
            ordinal: ordinal as i64,
            name: metadata
                .display_title
                .unwrap_or_else(|| task_dir_name.clone()),
            description: metadata.display_description,
            prompt,
            fixture_kind: "external".to_string(),
            fixture_ref: Some(fixture_ref),
            allowed_tools: Vec::new(),
            allowed_skills: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({ "external_reward": true }),
            max_iterations: None,
            timeout_seconds: parsed
                .agent
                .and_then(|agent| agent.timeout_sec)
                .map(|seconds| seconds as i64),
            protected_paths: Vec::new(),
            command_policy: Default::default(),
            network_policy: Default::default(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: now,
            updated_at: now,
        });
    }
    Ok(runtime::memory::BenchmarkDefinition {
        benchmark_id: benchmark_id.to_string(),
        name: name.to_string(),
        description: Some(format!(
            "Imported from the Harbor dataset at {} (pier:* targets execute the \
             container harness; scoring rides its verifier reward). Tasks resolve \
             through [benchmark.pier.datasets.{benchmark_id}]",
            dataset.display()
        )),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks,
    })
}

#[derive(serde::Deserialize, Default)]
struct PierTaskToml {
    #[serde(default)]
    metadata: Option<PierTaskMetadata>,
    #[serde(default)]
    agent: Option<PierTaskAgent>,
}

#[derive(serde::Deserialize, Default)]
struct PierTaskMetadata {
    #[serde(default)]
    task_id: String,
    #[serde(default)]
    display_title: Option<String>,
    #[serde(default)]
    display_description: Option<String>,
}

#[derive(serde::Deserialize)]
struct PierTaskAgent {
    #[serde(default)]
    timeout_sec: Option<f64>,
}

#[cfg(test)]
mod ablation_tests {
    use super::parse_ablation_arm;

    #[test]
    fn rejects_lever_values_the_runtime_would_silently_ignore() {
        let error = parse_ablation_arm("x:max_history_window=0")
            .unwrap_err()
            .to_string();
        assert!(error.contains(">= 1"), "{error}");
        let error = parse_ablation_arm("x:max_tool_output_chars=100")
            .unwrap_err()
            .to_string();
        assert!(error.contains(">= 128"), "{error}");
        // Exactly at the floors passes.
        parse_ablation_arm("x:max_history_window=1,max_tool_output_chars=128").unwrap();
    }

    #[test]
    fn parses_short_and_full_keys_with_per_lever_types() {
        let (name, map) = parse_ablation_arm(
            "balanced:loop_posture=balanced,compact_mode=true,max_history_window=40",
        )
        .expect("valid arm");
        assert_eq!(name, "balanced");
        assert_eq!(
            map.get("oxagent.loop_posture"),
            Some(&serde_json::json!("balanced"))
        );
        assert_eq!(
            map.get("oxagent.compact_mode"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            map.get("oxagent.max_history_window"),
            Some(&serde_json::json!(40))
        );
        // A baseline arm: name only, no levers.
        let (name, map) = parse_ablation_arm("baseline:").expect("empty levers");
        assert_eq!(name, "baseline");
        assert!(map.is_empty());
        // Full keys work too (automation passes the key it already has).
        let (_, map) = parse_ablation_arm("x:oxagent.loop_posture=trusted").expect("full key");
        assert_eq!(
            map.get("oxagent.loop_posture"),
            Some(&serde_json::json!("trusted"))
        );
    }

    #[test]
    fn rejects_unknown_levers_bad_types_and_bad_names_at_authoring_time() {
        assert!(parse_ablation_arm("x:sandbox_mode=full-access").is_err());
        assert!(parse_ablation_arm("x:compact_mode=yes").is_err());
        assert!(parse_ablation_arm("x:loop_posture=nope").is_err());
        assert!(parse_ablation_arm("x:max_history_window=-3").is_err());
        assert!(parse_ablation_arm("x:max_history_window").is_err());
        assert!(parse_ablation_arm("no-colon").is_err());
        assert!(parse_ablation_arm("bad name:loop_posture=balanced").is_err());
        assert!(parse_ablation_arm("x:loop_posture=balanced,system_prompt=").is_err());
    }
}

#[cfg(test)]
mod import_pier_tests {
    use super::import_pier_dataset;

    /// One Harbor task: task.toml (metadata + agent timeout) + instruction.md.
    fn write_task(dataset: &std::path::Path, dir_name: &str, task_id: &str, prompt: &str) {
        let dir = dataset.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("task.toml"),
            format!(
                "schema_version = \"1.3\"\n\
                 [metadata]\n\
                 task_id = \"{task_id}\"\n\
                 display_title = \"Task {task_id}\"\n\
                 display_description = \"About {task_id}\"\n\n\
                 [agent]\n\
                 timeout_sec = 10800.0\n\n\
                 [environment]\n\
                 docker_image = \"public.ecr.aws/x:v1\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("instruction.md"), prompt).unwrap();
    }

    #[test]
    fn imports_tasks_sorted_with_external_cells_and_reward_rule() {
        let dataset = tempfile::tempdir().unwrap();
        write_task(dataset.path(), "b-second", "task-b", "Do B.\n");
        write_task(dataset.path(), "a-first", "task-a", "Do A.\n");
        std::fs::create_dir(dataset.path().join("not-a-task")).unwrap();

        let definition =
            import_pier_dataset("deep-swe", "DeepSWE", dataset.path(), None, None).unwrap();
        assert_eq!(definition.benchmark_id, "deep-swe");
        assert_eq!(definition.tasks.len(), 2);
        // Directory order defines ordinals, regardless of import order.
        assert_eq!(definition.tasks[0].task_id, "task-a");
        assert_eq!(definition.tasks[1].task_id, "task-b");
        let task = &definition.tasks[0];
        assert_eq!(task.fixture_kind, "external");
        // fixture_ref is prefixed with the benchmark id so the invoker can
        // resolve it through [benchmark.pier.datasets]; task_id/name stay bare.
        assert_eq!(task.fixture_ref.as_deref(), Some("deep-swe/a-first"));
        assert_eq!(task.prompt, "Do A.\n");
        assert_eq!(task.timeout_seconds, Some(10800));
        assert_eq!(
            task.scoring_rules,
            serde_json::json!({ "external_reward": true })
        );
        assert!(task.verification_commands.is_empty());
        assert!(task.allowed_tools.is_empty());
    }

    #[test]
    fn limit_truncates_the_sorted_task_list() {
        let dataset = tempfile::tempdir().unwrap();
        write_task(dataset.path(), "a", "task-a", "A.\n");
        write_task(dataset.path(), "b", "task-b", "B.\n");
        write_task(dataset.path(), "c", "task-c", "C.\n");
        let definition =
            import_pier_dataset("deep-swe", "DeepSWE", dataset.path(), None, Some(2)).unwrap();
        assert_eq!(definition.tasks.len(), 2);
        assert_eq!(definition.tasks[1].task_id, "task-b");
    }

    #[test]
    fn empty_instruction_and_taskless_dataset_fail() {
        let dataset = tempfile::tempdir().unwrap();
        assert!(import_pier_dataset("deep-swe", "DeepSWE", dataset.path(), None, None).is_err());
        write_task(dataset.path(), "a", "task-a", "   \n");
        assert!(import_pier_dataset("deep-swe", "DeepSWE", dataset.path(), None, None).is_err());
    }
}

#[cfg(test)]
mod import_pier_tasks_file_tests {
    use super::import_pier_dataset;

    fn write_task(dataset: &std::path::Path, dir_name: &str, task_id: &str) {
        let dir = dataset.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("task.toml"),
            format!("[metadata]\ntask_id = \"{task_id}\"\n"),
        )
        .unwrap();
        std::fs::write(dir.join("instruction.md"), format!("Do {task_id}.\n")).unwrap();
    }

    #[test]
    fn tasks_file_imports_exactly_the_listed_dirs_in_file_order() {
        let dataset = tempfile::tempdir().unwrap();
        write_task(dataset.path(), "alpha", "task-a");
        write_task(dataset.path(), "beta", "task-b");
        write_task(dataset.path(), "gamma", "task-c");
        let subset = tempfile::tempdir().unwrap();
        // File order wins over directory order, unlisted dirs stay out.
        std::fs::write(
            subset.path().join("subset.txt"),
            "gamma\n\n# a comment line\nalpha\n",
        )
        .unwrap();

        let definition = import_pier_dataset(
            "deep-swe",
            "DeepSWE",
            dataset.path(),
            Some(&subset.path().join("subset.txt")),
            None,
        )
        .unwrap();
        let ids: Vec<&str> = definition
            .tasks
            .iter()
            .map(|task| task.task_id.as_str())
            .collect();
        assert_eq!(ids, vec!["task-c", "task-a"]);
        assert_eq!(
            definition.tasks[0].fixture_ref.as_deref(),
            Some("deep-swe/gamma")
        );
    }

    #[test]
    fn tasks_file_with_unknown_or_missing_names_fail_loudly() {
        let dataset = tempfile::tempdir().unwrap();
        write_task(dataset.path(), "alpha", "task-a");
        let subset = tempfile::tempdir().unwrap();
        std::fs::write(subset.path().join("s.txt"), "alpha\nnot-in-dataset\n").unwrap();
        assert!(import_pier_dataset(
            "deep-swe",
            "DeepSWE",
            dataset.path(),
            Some(&subset.path().join("s.txt")),
            None,
        )
        .is_err());
        std::fs::write(subset.path().join("empty.txt"), "\n# only comments\n").unwrap();
        assert!(import_pier_dataset(
            "deep-swe",
            "DeepSWE",
            dataset.path(),
            Some(&subset.path().join("empty.txt")),
            None,
        )
        .is_err());
    }
}
