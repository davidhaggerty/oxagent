//! Immutable tool catalog — a frozen collection of tools built once and never
//! mutated. The [`ToolCatalogBuilder`] accumulates tools, then [`build`] consumes
//! it and returns a read-only [`ToolCatalog`].
//!
//! This is the tool surface pinned by each [`RuntimeGeneration`]. Catalogs are
//! assembled before agent construction and are immutable for the generation's
//! lifetime.
//!
//! [`RuntimeGeneration`]: ../../runtime/struct.RuntimeGeneration.html

use std::sync::Arc;

use dashmap::DashMap;

use super::*;

/// A frozen, immutable collection of tools. Built by [`ToolCatalogBuilder`].
///
/// All read operations are O(1) hash lookups. The catalog is cheap to clone
/// (`Arc`-based interior) and can be shared across runs without synchronization.
#[derive(Debug, Clone)]
pub struct ToolCatalog {
    inner: Arc<ToolCatalogInner>,
    /// The skill_load tool's dispatch-steering cell — `None` when skill_load
    /// is not registered. The host backfills it with this catalog right
    /// after build; `filtered()` views carry it so scoped catalogs steer too.
    skill_load_catalog_cell: Option<builtin::SharedToolCatalogCell>,
}

#[derive(Debug)]
struct ToolCatalogInner {
    tools: DashMap<String, Arc<dyn Tool>>,
}

impl ToolCatalog {
    /// Look up a tool by name. Returns `None` if the tool is not registered.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.inner.tools.get(name).map(|t| Arc::clone(t.value()))
    }

    /// The skill_load tool's dispatch-steering cell, for the host to
    /// backfill with this (or a parent) catalog right after build.
    pub fn skill_load_catalog_cell(&self) -> Option<&builtin::SharedToolCatalogCell> {
        self.skill_load_catalog_cell.as_ref()
    }

    /// Check whether a tool exists in the catalog.
    pub fn has(&self, name: &str) -> bool {
        self.inner.tools.contains_key(name)
    }

    /// All tool schemas, sorted by name. Used to build the LLM function-calling
    /// body on every iteration.
    pub fn schemas(&self) -> Vec<ToolSchema> {
        let mut schemas: Vec<_> = self
            .inner
            .tools
            .iter()
            .map(|entry| entry.value().schema())
            .collect();
        schemas.sort_by(|left, right| left.name.cmp(&right.name));
        schemas
    }

    /// All tool names, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .inner
            .tools
            .iter()
            .map(|entry| entry.key().clone())
            .collect();
        names.sort();
        names
    }

    /// Whether the named tool mutates the workspace. Returns `false` for
    /// unknown tools so the caller can treat a missing tool as non-mutating.
    pub fn is_mutation(&self, name: &str) -> bool {
        self.inner
            .tools
            .get(name)
            .is_some_and(|tool| tool.is_mutation())
    }

    /// Build a role- or host-specific immutable view without sharing tools
    /// that are not valid for that execution role. The returned catalog still
    /// owns the same tool instances and is safe to retain for a run.
    pub fn filtered(&self, keep: impl Fn(&str) -> bool) -> Self {
        let inner = Arc::new(ToolCatalogInner {
            tools: self
                .inner
                .tools
                .iter()
                .filter(|entry| keep(entry.key()))
                .map(|entry| (entry.key().clone(), Arc::clone(entry.value())))
                .collect(),
        });
        Self {
            inner,
            skill_load_catalog_cell: self.skill_load_catalog_cell.clone(),
        }
    }
}

/// Builder for [`ToolCatalog`]. Accumulates tools and freezes them on [`build`].
///
/// # Example
///
/// ```ignore
/// let catalog = ToolCatalogBuilder::new()
///     .register(ReadTool)
///     .register(ProcessExecTool)
///     .register_dyn(Arc::new(mcp_tool))
///     .register_builtins(&config.tools)
///     .build();
/// ```
#[derive(Debug, Default)]
pub struct ToolCatalogBuilder {
    tools: Vec<Arc<dyn Tool>>,
    skill_load_catalog_cell: Option<builtin::SharedToolCatalogCell>,
}

impl ToolCatalogBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a concrete tool by value.
    pub fn register<T>(mut self, tool: T) -> Self
    where
        T: Tool + 'static,
    {
        self.tools.push(Arc::new(tool));
        self
    }

    /// Register an already-constructed trait object. Used by MCP and swarm
    /// tool construction, which build `Arc<dyn Tool>` in their own crates.
    pub fn register_dyn(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    /// Register all built-in tools that are enabled in config. Tools listed in
    /// `config.tools.disabled` are skipped; all others are registered.
    pub fn register_builtins(mut self, config: &config::ToolsConfig) -> Self {
        let is_enabled = |name: &str| -> bool { !config.disabled.iter().any(|d| d == name) };

        macro_rules! maybe_register {
            ($name:literal, $tool:expr) => {
                if is_enabled($name) {
                    self.tools.push(Arc::new($tool) as Arc<dyn Tool>);
                }
            };
        }

        maybe_register!("read", builtin::ReadTool);
        maybe_register!("grep", builtin::GrepTool);
        maybe_register!("glob", builtin::GlobTool);
        maybe_register!("workspace_patch", builtin::WorkspacePatchTool);
        maybe_register!("apply_patch", builtin::ApplyPatchTool);
        maybe_register!("edit", builtin::EditTool);
        maybe_register!("write", builtin::WriteTool);
        maybe_register!("process_exec", builtin::ProcessExecTool);
        maybe_register!("process_control", builtin::ProcessControlTool);
        // skill_load carries a catalog cell the host backfills after build
        // (dispatch steering: a requested name that matches a registered
        // TOOL answers "call it by name" instead of a skill error).
        if is_enabled("skill_load") {
            let (tool, catalog_cell) = builtin::SkillLoadTool::new();
            self.tools.push(Arc::new(tool) as Arc<dyn Tool>);
            self.skill_load_catalog_cell = Some(catalog_cell);
        }
        maybe_register!("todo", builtin::TodoTool);
        maybe_register!("update_plan", builtin::UpdatePlanTool);
        maybe_register!("enter_plan_mode", builtin::EnterPlanModeTool);
        maybe_register!("web_fetch", builtin::WebFetchTool);
        maybe_register!("view_image", builtin::ViewImageTool);
        maybe_register!("listen_audio", builtin::ListenAudioTool);
        maybe_register!("render_check", builtin::RenderCheckTool);

        self
    }

    /// Consume the builder and produce a frozen [`ToolCatalog`].
    ///
    /// After this call, the builder is consumed and the catalog is immutable.
    /// Any attempt to add tools after `build()` is a compile error (the builder
    /// is moved).
    pub fn build(self) -> ToolCatalog {
        let inner = Arc::new(ToolCatalogInner {
            tools: self
                .tools
                .into_iter()
                .map(|t| (t.name().to_string(), t))
                .collect(),
        });
        ToolCatalog {
            inner,
            skill_load_catalog_cell: self.skill_load_catalog_cell,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal `Tool` impl for catalog tests — the `tools` crate is a leaf
    /// and cannot depend on `swarm`, so we stub a named tool instead.
    #[derive(Debug)]
    struct StubTool {
        name: String,
        mutation: bool,
    }

    #[async_trait::async_trait]
    impl Tool for StubTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn schema(&self) -> ToolSchema {
            ToolSchema {
                name: self.name.clone(),
                description: String::new(),
                short_description: None,
                parameters: std::sync::Arc::new(serde_json::Value::Object(serde_json::Map::new())),
            }
        }
        async fn execute(
            &self,
            _ctx: ToolContext,
            _params: serde_json::Value,
        ) -> Result<ToolResult> {
            Ok(ToolResult {
                tool_name: self.name.clone(),
                output: String::new(),
                error: None,
                data: None,
            })
        }
        fn is_mutation(&self) -> bool {
            self.mutation
        }
    }

    #[test]
    fn builder_accumulates_and_build_freezes() {
        let catalog = ToolCatalogBuilder::new()
            .register(StubTool {
                name: "alpha".into(),
                mutation: false,
            })
            .register(StubTool {
                name: "beta".into(),
                mutation: true,
            })
            .build();

        assert!(catalog.has("alpha"));
        assert!(catalog.has("beta"));
        assert!(!catalog.has("gamma"));
    }

    #[test]
    fn catalog_get_returns_none_for_missing() {
        let catalog = ToolCatalogBuilder::new().build();
        assert!(catalog.get("nonexistent").is_none());
    }

    #[test]
    fn catalog_schemas_are_sorted() {
        let catalog = ToolCatalogBuilder::new()
            .register(StubTool {
                name: "z_tool".into(),
                mutation: false,
            })
            .register(StubTool {
                name: "a_tool".into(),
                mutation: false,
            })
            .build();

        let schemas = catalog.schemas();
        assert_eq!(schemas.len(), 2);
        assert_eq!(schemas[0].name, "a_tool");
        assert_eq!(schemas[1].name, "z_tool");
    }

    #[test]
    fn catalog_names_are_sorted() {
        let catalog = ToolCatalogBuilder::new()
            .register(StubTool {
                name: "z_tool".into(),
                mutation: false,
            })
            .register(StubTool {
                name: "a_tool".into(),
                mutation: false,
            })
            .build();

        let names = catalog.names();
        assert_eq!(names, vec!["a_tool", "z_tool"]);
    }

    #[test]
    fn catalog_is_mutation_and_parallel_safe() {
        let catalog = ToolCatalogBuilder::new()
            .register(StubTool {
                name: "reader".into(),
                mutation: false,
            })
            .register(StubTool {
                name: "writer".into(),
                mutation: true,
            })
            .build();

        assert!(!catalog.is_mutation("reader"));
        assert!(catalog.is_mutation("writer"));

        // Unknown tools are neither.
        assert!(!catalog.is_mutation("unknown"));
    }

    #[test]
    fn register_dyn_works_with_trait_objects() {
        let tool: Arc<dyn Tool> = Arc::new(StubTool {
            name: "dyn_tool".into(),
            mutation: false,
        });
        let catalog = ToolCatalogBuilder::new().register_dyn(tool).build();
        assert!(catalog.has("dyn_tool"));
    }

    #[test]
    fn register_builtins_all_enabled() {
        let tools_config = config::ToolsConfig::default();
        let catalog = ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .build();

        let expected = vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "edit",
            "write",
            "process_exec",
            "process_control",
            "skill_load",
            "todo",
            "update_plan",
            "enter_plan_mode",
            "web_fetch",
            "view_image",
            "listen_audio",
            "render_check",
        ];

        for name in &expected {
            assert!(catalog.has(name), "Missing tool: {}", name);
        }
        assert_eq!(catalog.names().len(), expected.len());
    }

    #[test]
    fn builtins_have_distilled_short_descriptions() {
        let tools_config = config::ToolsConfig::default();
        let catalog = ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .build();

        for schema in catalog.schemas() {
            let short = schema.short_description.unwrap_or_else(|| {
                panic!(
                    "tool `{}` has no distilled one-line description — add \
                     `.with_short_description(\"...\")` to its schema()",
                    schema.name
                )
            });
            assert!(
                !short.trim().is_empty(),
                "`{}` short description is empty",
                schema.name
            );
            assert!(
                short.len() < schema.description.len(),
                "`{}` short description must be shorter than its prose description",
                schema.name
            );
            // One-line discipline: the distilled line renders as a single
            // `- name: ...` index entry without introducing a second bullet.
            assert!(
                short.lines().count() == 1,
                "`{}` short description must be a single line",
                schema.name
            );
            // Length discipline: this line is what every request pays for —
            // `short_line` returns a curated line verbatim, and the core
            // wire-surface budget sums exactly these strings. The fallback
            // path (first line of the prose) is already truncated at
            // `SHORT_LINE_MAX`; a curated line had no bound at all, so the
            // two paths of the same contract disagreed.
            assert!(
                short.len() <= crate::SHORT_LINE_MAX,
                "`{}` short description is {} bytes; the wire carries it \
                 verbatim, so it must fit `SHORT_LINE_MAX` ({})",
                schema.name,
                short.len(),
                crate::SHORT_LINE_MAX
            );
        }
    }

    #[test]
    fn register_builtins_selective_disable() {
        let tools_config = config::ToolsConfig {
            disabled: vec!["process_exec".to_string()],
            overrides: std::collections::HashMap::new(),
        };

        let catalog = ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .build();

        assert!(
            !catalog.has("process_exec"),
            "process_exec should be disabled"
        );
        assert!(
            catalog.has("web_fetch"),
            "web_fetch should still be enabled"
        );
        assert!(catalog.has("read"), "read should still be enabled");

        assert_eq!(catalog.names().len(), 17 - 1);
    }

    #[test]
    fn empty_catalog_has_no_tools() {
        let catalog = ToolCatalogBuilder::new().build();
        assert!(catalog.names().is_empty());
        assert!(catalog.schemas().is_empty());
    }

    /// Wire-size drift guard: every tool this crate registers serializes under
    /// a hard per-tool byte ceiling. Tool descriptions are the most common
    /// place token bloat creeps in (the benchmark tools once shipped 8.4 KB
    /// and `process_exec` 5.2 KB on every request), and the reactive guidance
    /// they accumulate belongs in the failure path (recovery hints, preflight
    /// rejections) where it is actually read — not on the wire of every
    /// request. ~2,500 bytes ≈ 600 tokens for a single-purpose tool;
    /// multi-action tools (more than 10 top-level properties — the
    /// `action`-enum pattern) legitimately carry one line per action and 18
    /// fields of structure, and get 4,000 — still under a 5,000-byte
    /// compaction ceiling. When a schema needs to grow past its ceiling,
    /// shrink something else first; raising a ceiling is a deliberate act.
    ///
    /// Raised 2,500 → 2,600 while `process_control` gained `until` and kept
    /// the job-state vocabulary its `status` line names: that tool measures
    /// 2,493 bytes, seven shy of the old ceiling. The shared ceiling moves
    /// instead of the prose — the state list is the guidance a model reads
    /// when it polls, and shaving it to sit under a round number is the wrong
    /// trade. The slack is shared, not earmarked; the next addition still has
    /// to earn its bytes.
    #[test]
    fn wire_schemas_stay_under_per_tool_budget() {
        const PER_TOOL_BUDGET_BYTES: usize = 2_600;
        const MULTI_ACTION_BUDGET_BYTES: usize = 4_000;
        const MULTI_ACTION_PROPERTIES: usize = 10;
        let tools_config = config::ToolsConfig::default();
        let mut builder = ToolCatalogBuilder::new().register_builtins(&tools_config);
        for tool in benchmark_control::benchmark_control_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in builtin::router_probe_tools() {
            builder = builder.register_dyn(tool);
        }
        for schema in builder.build().schemas() {
            let bytes = serialized_len(&schema);
            let properties = schema
                .parameters
                .get("properties")
                .and_then(serde_json::Value::as_object)
                .map(|props| props.len())
                .unwrap_or(0);
            let budget = if properties > MULTI_ACTION_PROPERTIES {
                MULTI_ACTION_BUDGET_BYTES
            } else {
                PER_TOOL_BUDGET_BYTES
            };
            assert!(
                bytes <= budget,
                "`{}` serializes to {bytes} bytes on the wire (budget {budget}) — \
                 trim the description or move the guidance into the failure path \
                 that needs it",
                schema.name
            );
        }
    }

    /// Catalog-level wire-budget drift guard: the default catalog's whole
    /// serialized `tools` array and its textual `name — summary` index each
    /// stay under a hard ceiling. Measured at 1e511d4a — 16 tools,
    /// 19,071 serialized bytes, 854 index chars — and padded 10% (budgets
    /// 20,978 bytes / 939 chars). The per-tool budget above bounds one
    /// schema; nothing bounded the SUM, so a new tool or a prose-heavy
    /// description could grow every request's wire bill silently. When the
    /// catalog legitimately grows (a new core tool, richer parameters),
    /// remeasure and raise the ceiling on purpose — the failure message
    /// names the numbers to do it with.
    ///
    /// Raised 20,978 → 21,400 when `process_control` gained `until`
    /// (world-state waits: port / http / file / job, returning the moment a
    /// condition holds instead of sleeping out a window) — measured 21,305
    /// bytes. The growth is the capability itself, the predicate list and its
    /// one-prompt explanation, so the ceiling moves with it rather than
    /// shaving guidance out of other tools; no other tool's description
    /// changed. Revisit if the surface needs the bytes back.
    #[test]
    fn default_catalog_wire_budget_is_pinned() {
        const TOOLS_BUDGET_BYTES: usize = 21_400;
        const INDEX_BUDGET_CHARS: usize = 939;
        let tools_config = config::ToolsConfig::default();
        let catalog = ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .build();
        let schemas = catalog.schemas();

        let tools_bytes = serde_json::to_string(&schemas)
            .expect("tool schemas serialize")
            .len();
        let index_chars: usize = schemas
            .iter()
            .map(|schema| {
                format!("- {}: {}", schema.name, schema.short_line())
                    .chars()
                    .count()
            })
            .sum();

        assert!(
            tools_bytes <= TOOLS_BUDGET_BYTES,
            "the default catalog's serialized `tools` field is {tools_bytes} bytes \
             (budget {TOOLS_BUDGET_BYTES}, measured 19,071 at 1e511d4a) — trim a \
             description or, if the growth is legitimate, remeasure and raise the \
             ceiling deliberately",
        );
        assert!(
            index_chars <= INDEX_BUDGET_CHARS,
            "the default catalog's textual tool index is {index_chars} chars \
             (budget {INDEX_BUDGET_CHARS}, measured 854 at 1e511d4a) — tighten a \
             distilled line or, if the growth is legitimate, remeasure and raise \
             the ceiling deliberately",
        );
    }

    /// Compact `{"name":…,"description":…,"parameters":…}` length — the
    /// dominant part of the OpenAI-style wire envelope for a tool.
    fn serialized_len(schema: &ToolSchema) -> usize {
        serde_json::to_string(&serde_json::json!({
            "name": schema.name,
            "description": schema.description,
            "parameters": schema.parameters,
        }))
        .unwrap_or_default()
        .len()
    }

    #[test]
    fn catalog_is_clone_cheap() {
        let catalog = ToolCatalogBuilder::new()
            .register(StubTool {
                name: "tool".into(),
                mutation: false,
            })
            .build();

        let cloned = catalog.clone();
        assert!(cloned.has("tool"));
        // Both point to the same inner Arc.
        assert!(Arc::ptr_eq(&catalog.inner, &cloned.inner));
    }
}
