//! Repository-owned prompt assets imported into SQLite at store initialization.
//!
//! Markdown files are the editable source of truth. SQLite keeps a durable,
//! inspectable catalog so profiles and user-created prompts can reference
//! stable IDs without embedding prompt bodies in provider configuration.

#[derive(Debug, Clone, Copy)]
pub struct BuiltinPromptAsset {
    pub id: &'static str,
    pub kind: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub source_path: &'static str,
    pub body: &'static str,
}

#[derive(Debug, Clone)]
pub struct PromptAssetInput {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub description: String,
    pub body: String,
    pub source_path: Option<String>,
    pub built_in: bool,
}

pub const BUILTIN_PROMPT_ASSETS: &[BuiltinPromptAsset] = &[
    BuiltinPromptAsset {
        id: "default",
        kind: "system",
        name: "OxAgent (default)",
        description: "Capable general-purpose software engineering assistant.",
        source_path: "default_sysprompt.md",
        body: include_str!("../../../default_sysprompt.md"),
    },
    BuiltinPromptAsset {
        id: "software-engineer",
        kind: "system",
        name: "Software Engineer",
        description: "Senior engineer: careful changes, tests, minimal diffs.",
        source_path: "prompts/system/software-engineer.md",
        body: include_str!("../../../prompts/system/software-engineer.md"),
    },
    BuiltinPromptAsset {
        id: "code-reviewer",
        kind: "system",
        name: "Code Reviewer",
        description: "Constructive, specific, severity-ordered review feedback.",
        source_path: "prompts/system/code-reviewer.md",
        body: include_str!("../../../prompts/system/code-reviewer.md"),
    },
    BuiltinPromptAsset {
        id: "pair-programmer",
        kind: "system",
        name: "Pair Programmer",
        description: "Collaborative, explanatory, step-by-step.",
        source_path: "prompts/system/pair-programmer.md",
        body: include_str!("../../../prompts/system/pair-programmer.md"),
    },
    BuiltinPromptAsset {
        id: "concise",
        kind: "system",
        name: "Concise",
        description: "Shortest useful answer, no filler.",
        source_path: "prompts/system/concise.md",
        body: include_str!("../../../prompts/system/concise.md"),
    },
    BuiltinPromptAsset {
        id: "researcher",
        kind: "system",
        name: "Researcher",
        description: "Thorough, evidence-grounded, cites sources.",
        source_path: "prompts/system/researcher.md",
        body: include_str!("../../../prompts/system/researcher.md"),
    },
    BuiltinPromptAsset {
        id: "benchmark-engineer",
        kind: "system",
        name: "Benchmark Engineer",
        description: "Authors, runs, and analyzes benchmarks end-to-end.",
        source_path: "prompts/system/benchmark-engineer.md",
        body: include_str!("../../../prompts/system/benchmark-engineer.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxagent-compact",
        kind: "runtime",
        name: "OxAgent compact base",
        description: "Short base prompt for compact mode.",
        source_path: "prompts/oxagent-compact.md",
        body: include_str!("../../../prompts/oxagent-compact.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxagent-full",
        kind: "runtime",
        name: "OxAgent full base",
        description: "Full base prompt for capable models.",
        source_path: "prompts/oxagent-full.md",
        body: include_str!("../../../prompts/oxagent-full.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/brain-router-system",
        kind: "runtime",
        name: "Brain Router system",
        description: "System instructions for prompt-based routing.",
        source_path: "prompts/brain-router-system.md",
        body: include_str!("../../../prompts/brain-router-system.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/brain-router-user",
        kind: "runtime",
        name: "Brain Router user template",
        description: "User template for prompt-based routing.",
        source_path: "prompts/brain-router-user.md",
        body: include_str!("../../../prompts/brain-router-user.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/compaction-summarizer",
        kind: "runtime",
        name: "Compaction summarizer",
        description: "System instructions for history compaction.",
        source_path: "prompts/compaction-summarizer.md",
        body: include_str!("../../../prompts/compaction-summarizer.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/compaction-user",
        kind: "runtime",
        name: "Compaction user template",
        description: "User template for history compaction.",
        source_path: "prompts/compaction-user.md",
        body: include_str!("../../../prompts/compaction-user.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/consult-task",
        kind: "runtime",
        name: "Consult task template",
        description: "User template for Small Brain guidance requests.",
        source_path: "prompts/consult-task.md",
        body: include_str!("../../../prompts/consult-task.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-consult-recovery",
        kind: "runtime",
        name: "OxLoop Consult recovery wrapper",
        description: "Wrapper that feeds bounded Consult guidance back into the active run.",
        source_path: "prompts/oxloop-consult-recovery.md",
        body: include_str!("../../../prompts/oxloop-consult-recovery.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/consult-tool",
        kind: "runtime",
        name: "Consult tool contract",
        description: "Guidance contract for Small Brain reach-up requests.",
        source_path: "prompts/consult-tool.md",
        body: include_str!("../../../prompts/consult-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/session-title-system",
        kind: "runtime",
        name: "Session title system",
        description: "System instructions for automatic session titles.",
        source_path: "prompts/session-title-system.md",
        body: include_str!("../../../prompts/session-title-system.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/session-work-planner-system",
        kind: "runtime",
        name: "Session work planner system",
        description: "System instructions for persistent work planning.",
        source_path: "prompts/session-work-planner-system.md",
        body: include_str!("../../../prompts/session-work-planner-system.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/session-work-planner-user",
        kind: "runtime",
        name: "Session work planner user template",
        description: "User template for persistent work planning.",
        source_path: "prompts/session-work-planner-user.md",
        body: include_str!("../../../prompts/session-work-planner-user.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/attachment-inline",
        kind: "runtime",
        name: "Inline attachment instruction",
        description: "Instruction used when image content is embedded in a message.",
        source_path: "prompts/attachment-inline.md",
        body: include_str!("../../../prompts/attachment-inline.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/attachment-files",
        kind: "runtime",
        name: "Attached files context heading",
        description: "Heading used when attached files are added to a user message.",
        source_path: "prompts/attachment-files.md",
        body: include_str!("../../../prompts/attachment-files.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/llm-text-tool-protocol",
        kind: "runtime",
        name: "Text tool protocol",
        description: "Instruction for providers using text-encoded tool calls.",
        source_path: "prompts/llm-text-tool-protocol.md",
        body: include_str!("../../../prompts/llm-text-tool-protocol.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/process-exec-tool",
        kind: "runtime",
        name: "Process execution tool contract",
        description: "Structured command and argument contract for process execution.",
        source_path: "prompts/process-exec-tool.md",
        body: include_str!("../../../prompts/process-exec-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/apply-patch-tool",
        kind: "runtime",
        name: "Apply patch tool contract",
        description: "Atomic multi-hunk patch contract.",
        source_path: "prompts/apply-patch-tool.md",
        body: include_str!("../../../prompts/apply-patch-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/read-tool",
        kind: "runtime",
        name: "Read tool contract",
        description: "Bounded workspace file reading contract.",
        source_path: "prompts/read-tool.md",
        body: include_str!("../../../prompts/read-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/grep-tool",
        kind: "runtime",
        name: "Grep tool contract",
        description: "Bounded workspace text-search contract.",
        source_path: "prompts/grep-tool.md",
        body: include_str!("../../../prompts/grep-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/glob-tool",
        kind: "runtime",
        name: "Glob tool contract",
        description: "Bounded workspace path-discovery contract.",
        source_path: "prompts/glob-tool.md",
        body: include_str!("../../../prompts/glob-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/workspace-patch-tool",
        kind: "runtime",
        name: "Workspace patch tool contract",
        description: "Mutation-only create, update, and delete contract.",
        source_path: "prompts/workspace-patch-tool.md",
        body: include_str!("../../../prompts/workspace-patch-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/workspace-patch-invalid-params",
        kind: "runtime",
        name: "Workspace patch parameter correction",
        description: "Correction after a read operation is sent to the mutation tool.",
        source_path: "prompts/workspace-patch-invalid-params.md",
        body: include_str!("../../../prompts/workspace-patch-invalid-params.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/workspace-patch-large-rewrite",
        kind: "runtime",
        name: "Workspace patch large-rewrite guard",
        description: "Correction guidance when an update would erase most of a file.",
        source_path: "prompts/workspace-patch-large-rewrite.md",
        body: include_str!("../../../prompts/workspace-patch-large-rewrite.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/todo-tool",
        kind: "runtime",
        name: "Todo tool contract",
        description: "Full-list progress tracking contract for long-horizon work.",
        source_path: "prompts/todo-tool.md",
        body: include_str!("../../../prompts/todo-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/update-plan-tool",
        kind: "runtime",
        name: "Update plan tool contract",
        description: "Plan-tracking tool (step/completed wire shape, \
                      translated internally to the todo contract).",
        source_path: "prompts/update-plan-tool.md",
        body: include_str!("../../../prompts/update-plan-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/browser-session-tool",
        kind: "runtime",
        name: "Browser session tool contract",
        description: "Ordered action contract for browser sessions.",
        source_path: "prompts/browser-session-tool.md",
        body: include_str!("../../../prompts/browser-session-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/web-fetch-tool",
        kind: "runtime",
        name: "Web fetch tool contract",
        description: "HTTP(S) fetch and extraction contract.",
        source_path: "prompts/web-fetch-tool.md",
        body: include_str!("../../../prompts/web-fetch-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/skill-load-tool",
        kind: "runtime",
        name: "Skill load tool contract",
        description: "Allowed Agent Skill loading contract.",
        source_path: "prompts/skill-load-tool.md",
        body: include_str!("../../../prompts/skill-load-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/mutation-verifier",
        kind: "runtime",
        name: "Mutation verifier",
        description: "Evidence appended after a workspace mutation.",
        source_path: "prompts/mutation-verifier.md",
        body: include_str!("../../../prompts/mutation-verifier.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/session-work-execution",
        kind: "runtime",
        name: "Session work execution",
        description: "Instruction for advancing one persistent work item.",
        source_path: "prompts/session-work-execution.md",
        body: include_str!("../../../prompts/session-work-execution.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/swarm-task",
        kind: "runtime",
        name: "Swarm task",
        description: "Instruction that starts a Grug Swarm planning turn.",
        source_path: "prompts/swarm-task.md",
        body: include_str!("../../../prompts/swarm-task.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/swarm-worker",
        kind: "runtime",
        name: "Swarm worker persona",
        description: "Role contract prepended to every Grug child's task message: execute the bounded task, treat the task text as a binding contract, own the implementation inside it. The `{seat_contract}` placeholder is filled per seat at composition — a worktree child, a read-only child, and a direct-write child are told the workspace each one actually has.",
        source_path: "prompts/swarm-worker.md",
        body: include_str!("../../../prompts/swarm-worker.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/swarm-spawn-tool",
        kind: "runtime",
        name: "Swarm spawn tool contract",
        description: "Delegation contract for Big Brain fan-out tasks.",
        source_path: "prompts/swarm-spawn-tool.md",
        body: include_str!("../../../prompts/swarm-spawn-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/swarm-apply-tool",
        kind: "runtime",
        name: "Swarm apply tool contract",
        description: "Explicit child-artifact apply contract.",
        source_path: "prompts/swarm-apply-tool.md",
        body: include_str!("../../../prompts/swarm-apply-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/undeclared-tool",
        kind: "runtime",
        name: "Undeclared tool result",
        description: "Recovery message after a model requests an unavailable tool.",
        source_path: "prompts/undeclared-tool.md",
        body: include_str!("../../../prompts/undeclared-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-context-warn",
        kind: "runtime",
        name: "OxLoop context warning",
        description: "Wind-down guidance at 80 percent context pressure.",
        source_path: "prompts/oxloop-context-warn.md",
        body: include_str!("../../../prompts/oxloop-context-warn.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-context-critical",
        kind: "runtime",
        name: "OxLoop critical context warning",
        description: "Wind-down guidance at 95 percent context pressure.",
        source_path: "prompts/oxloop-context-critical.md",
        body: include_str!("../../../prompts/oxloop-context-critical.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-planning",
        kind: "runtime",
        name: "OxLoop planning nudge",
        description: "Guidance to externalize a multi-step objective.",
        source_path: "prompts/oxloop-planning.md",
        body: include_str!("../../../prompts/oxloop-planning.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-malformed-tool-args",
        kind: "runtime",
        name: "OxLoop malformed tool arguments",
        description: "Repair guidance after malformed tool-call JSON.",
        source_path: "prompts/oxloop-malformed-tool-args.md",
        body: include_str!("../../../prompts/oxloop-malformed-tool-args.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-repeated-failure",
        kind: "runtime",
        name: "OxLoop repeated failure",
        description: "Repair guidance after an identical failing retry.",
        source_path: "prompts/oxloop-repeated-failure.md",
        body: include_str!("../../../prompts/oxloop-repeated-failure.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-repeated-success",
        kind: "runtime",
        name: "OxLoop repeated success",
        description: "Action guidance after an identical successful retry.",
        source_path: "prompts/oxloop-repeated-success.md",
        body: include_str!("../../../prompts/oxloop-repeated-success.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-inspection",
        kind: "runtime",
        name: "OxLoop inspection nudge",
        description: "Action guidance after repeated read-only turns.",
        source_path: "prompts/oxloop-inspection.md",
        body: include_str!("../../../prompts/oxloop-inspection.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-inspection-final",
        kind: "runtime",
        name: "OxLoop final inspection nudge",
        description: "Final action warning after repeated read-only turns.",
        source_path: "prompts/oxloop-inspection-final.md",
        body: include_str!("../../../prompts/oxloop-inspection-final.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-inspection-blocked",
        kind: "runtime",
        name: "OxLoop inspection action phase",
        description: "Hard action-phase instruction after the inspection budget is exhausted.",
        source_path: "prompts/oxloop-inspection-blocked.md",
        body: include_str!("../../../prompts/oxloop-inspection-blocked.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-inspection-blocked-result",
        kind: "runtime",
        name: "OxLoop blocked inspection result",
        description: "Tool result returned when read-only calls are blocked in the action phase.",
        source_path: "prompts/oxloop-inspection-blocked-result.md",
        body: include_str!("../../../prompts/oxloop-inspection-blocked-result.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-empty-after-tool",
        kind: "runtime",
        name: "OxLoop empty-after-tool retry",
        description: "Retry instruction after an empty response following a tool result.",
        source_path: "prompts/oxloop-empty-after-tool.md",
        body: include_str!("../../../prompts/oxloop-empty-after-tool.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-empty-response",
        kind: "runtime",
        name: "OxLoop empty response retry",
        description: "Retry instruction after an empty response.",
        source_path: "prompts/oxloop-empty-response.md",
        body: include_str!("../../../prompts/oxloop-empty-response.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-output-guard",
        kind: "runtime",
        name: "OxLoop output guard",
        description: "Recovery instruction after an overlong provider response.",
        source_path: "prompts/oxloop-output-guard.md",
        body: include_str!("../../../prompts/oxloop-output-guard.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-tool-contract",
        kind: "runtime",
        name: "OxLoop tool-use contract",
        description: "First-action contract for workspace tasks.",
        source_path: "prompts/oxloop-tool-contract.md",
        body: include_str!("../../../prompts/oxloop-tool-contract.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/guardrails",
        kind: "runtime",
        name: "Guardrails",
        description: "Always-on injection, secrets, and security guardrails.",
        source_path: "prompts/guardrails.md",
        body: include_str!("../../../prompts/guardrails.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-completion-gate",
        kind: "runtime",
        name: "OxLoop completion gate",
        description: "Completion guard when todos remain open.",
        source_path: "prompts/oxloop-completion-gate.md",
        body: include_str!("../../../prompts/oxloop-completion-gate.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-goal-verification",
        kind: "runtime",
        name: "OxLoop goal verification nudge",
        description: "Nudge after the goal verifier rejects a completion claim.",
        source_path: "prompts/oxloop-goal-verification.md",
        body: include_str!("../../../prompts/oxloop-goal-verification.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-budget-reconcile",
        kind: "runtime",
        name: "OxLoop budget reconciliation",
        description: "Final report guidance after the iteration budget is reached.",
        source_path: "prompts/oxloop-budget-reconcile.md",
        body: include_str!("../../../prompts/oxloop-budget-reconcile.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-consult-compact",
        kind: "runtime",
        name: "OxLoop compact consult guidance",
        description: "Consult escalation guidance for compact mode.",
        source_path: "prompts/oxloop-consult-compact.md",
        body: include_str!("../../../prompts/oxloop-consult-compact.md"),
    },
    BuiltinPromptAsset {
        id: "runtime/oxloop-consult-full",
        kind: "runtime",
        name: "OxLoop consult guidance",
        description: "Consult escalation guidance for full mode.",
        source_path: "prompts/oxloop-consult-full.md",
        body: include_str!("../../../prompts/oxloop-consult-full.md"),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn system_assets() -> impl Iterator<Item = &'static BuiltinPromptAsset> {
        BUILTIN_PROMPT_ASSETS
            .iter()
            .filter(|asset| asset.kind == "system")
    }

    #[test]
    fn system_catalog_is_nonempty_and_well_formed() {
        let assets: Vec<_> = system_assets().collect();
        assert!(!assets.is_empty());
        let mut seen = std::collections::HashSet::new();
        for asset in &assets {
            assert!(!asset.id.is_empty(), "asset id must be non-empty");
            assert!(!asset.name.is_empty(), "asset name must be non-empty");
            assert!(seen.insert(asset.id), "duplicate asset id: {}", asset.id);
            // ids are kebab-case so they're safe to interpolate into URLs.
            assert!(
                asset
                    .id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "asset id must be kebab-case: {}",
                asset.id
            );
            assert!(
                !asset.body.trim().is_empty(),
                "{} has an empty body",
                asset.id
            );
        }
    }

    #[test]
    fn default_asset_carries_long_horizon_guidance() {
        // The default asset is the long-horizon system prompt, so it must name
        // the machinery the loop actually wires up. Guard against silently
        // reverting to the old "be concise, avoid preamble" note that
        // undercuts that discipline.
        let body = system_assets()
            .find(|asset| asset.id == "default")
            .expect("default asset present")
            .body;
        let lower = body.to_lowercase();
        assert!(lower.contains("todo"), "{lower}");
        assert!(lower.contains("objective"), "{lower}");
        assert!(lower.contains("context pressure"), "{lower}");
        assert!(lower.contains("consult"), "{lower}");
    }

    #[test]
    fn default_persona_leads_with_outcome_and_respects_the_workspace() {
        // The persona's communication contract (outcome first, real errors)
        // and its uncommitted-work guard are load-bearing operator surfaces;
        // a rewrite that drops either has lost its purpose, not just its
        // wording.
        let body = system_assets()
            .find(|asset| asset.id == "default")
            .expect("default asset present")
            .body
            .to_lowercase();
        assert!(body.contains("lead with the outcome"), "{body}");
        assert!(body.contains("never revert"), "{body}");
        assert!(body.contains("two genuinely different attempts"), "{body}");
    }

    #[test]
    fn benchmark_engineer_asset_names_the_benchmark_tools() {
        // The benchmark-engineer asset teaches tool routing and authoring
        // idioms; if it stops naming the three benchmark tools it has been
        // gutted to a generic persona and lost its purpose.
        let body = system_assets()
            .find(|asset| asset.id == "benchmark-engineer")
            .expect("benchmark-engineer asset present")
            .body;
        let lower = body.to_ascii_lowercase();
        for tool in ["benchmark_control", "benchmark_inspect", "benchmark_query"] {
            assert!(lower.contains(tool), "asset must name {tool}");
        }
    }

    #[tokio::test]
    async fn seeded_swarm_assets_round_trip_the_repo_files() {
        // `import_builtin_prompt_assets` writes the built-in catalog (whose
        // bodies are include_str! of the repo files) into a fresh database.
        // The seeded `runtime/swarm-task` / `runtime/swarm-worker` rows must
        // read back byte-identical to the files the runner and the gateway
        // render — an edited prompts/*.md that fails to reach the DB would
        // leave a stale planner prompt live in every existing install (the
        // 3-up rewrite, docs/grug-swarm.md §2b).
        let dir = tempfile::tempdir().unwrap();
        let memory = crate::Memory::load_persistent(dir.path().join("assets.db"))
            .await
            .unwrap();
        for id in ["runtime/swarm-task", "runtime/swarm-worker"] {
            let expected = BUILTIN_PROMPT_ASSETS
                .iter()
                .find(|asset| asset.id == id)
                .expect("swarm asset in the built-in catalog")
                .body;
            let row = memory
                .get_prompt_asset(id)
                .await
                .expect("seed read")
                .unwrap_or_else(|| panic!("{id} seeded on a fresh database"));
            assert_eq!(
                row.body, expected,
                "{id} seeded body must round-trip the repo file"
            );
        }
        // The 3-up content markers rode along (spot-check the tier change is
        // actually in the seeded planner prompt).
        let planner = memory
            .get_prompt_asset("runtime/swarm-task")
            .await
            .unwrap()
            .expect("planner asset");
        assert!(
            planner.body.contains("2–3 children per wave"),
            "the seeded planner prompt carries the 3-up framing: {}",
            planner.body
        );
        // The budget-reconcile final report must surface uncommitted work
        // (gateway-audit P7): a run that dies at the iteration cap with
        // modified files names them, so nothing strands silently.
        let reconcile = memory
            .get_prompt_asset("runtime/oxloop-budget-reconcile")
            .await
            .unwrap()
            .expect("reconcile asset");
        assert!(
            reconcile.body.contains("Uncommitted work:"),
            "the seeded reconcile prompt carries the uncommitted-work contract: {}",
            reconcile.body
        );
    }
}
