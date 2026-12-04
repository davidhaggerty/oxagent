//! Agent Skill discovery, packaging, and multi-scope catalog access.
//!
//! OxAgent skills follow the cross-tool Agent Skills convention: a
//! directory `<name>/SKILL.md` whose YAML
//! frontmatter carries at minimum `name` + `description`. Skills are
//! discovered from three precedence-ordered scopes — **Bundled** (shipped with
//! OxAgent) < **User** (`~/.agents/skills`) < **Workspace**
//! (`<workspace>/.agents/skills`) — where a higher-precedence scope shadows a
//! same-named skill in a lower one. The catalog always
//! lists every discovered copy; only the highest-precedence copy loads.
//!
//! Frontmatter is permissive: recognized keys (`name`, `description`,
//! `short-description`, `when_to_use`, `license`, `compatibility`, `triggers`,
//! `advertise`, `metadata`) are parsed and unknown keys are ignored with a
//! warning, so any standard SKILL.md — including minimal skills that carry
//! only `metadata`/`license` — drops in without a discovery error.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shared::error::{Error, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use yaml_rust2::{Yaml, YamlLoader};

/// The workspace-relative skills directory (the cross-tool convention shared
/// by ).
pub const SKILLS_PATH: &str = ".agents/skills";
/// The user-wide skills directory under the home folder.
pub const USER_SKILLS_PATH: &str = ".agents/skills";
/// The channel stamped on force-loaded skill runs (`/skill <name> [prompt]`).
/// A harness channel, not a delivery channel: it tells the agent loop that
/// this turn's transcript row is the loop's own directive (the skill body the
/// model runs on), so the row persists as a system note — the middle box
/// between the operator's message and the reply — and never as a chat bubble
/// wearing the operator's words. Lives here (not in `runtime::slash`) so the
/// agent crate can key the row role off it without a cycle.
pub const SKILL_CHANNEL: &str = "skill";
const SKILL_FILE: &str = "SKILL.md";
const MAX_SKILL_FILE_BYTES: u64 = 256 * 1024;
const MAX_PACKAGE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACKAGE_FILES: usize = 128;
const MAX_NAME_BYTES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 1024;
const MAX_SHORT_DESCRIPTION_BYTES: usize = 250;
const MAX_WHEN_TO_USE_BYTES: usize = 1024;
const MAX_TRIGGERS: usize = 8;
const MAX_TRIGGER_BYTES: usize = 64;

/// The three precedence-ordered skill scopes. Higher variants shadow lower
/// ones for the same skill name (Workspace > User > Bundled).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "lowercase")]
pub enum SkillScope {
    /// Ships with OxAgent itself; materialized read-only under the config dir.
    Bundled,
    /// `~/.agents/skills` — shared across every project for this user.
    User,
    /// `<workspace>/.agents/skills` — the highest-precedence scope. The
    /// default so a freshly created single-scope summary keeps the historical
    /// workspace scope without every legacy caller setting it.
    #[default]
    Workspace,
}

impl SkillScope {
    /// Lowercase wire label used by SQLite (`skill_overrides.scope`) and the
    /// gateway (`SkillSummary.scope`). The single source of truth — the serde
    /// derives on [`SkillScope`] must agree.
    pub fn as_str(self) -> &'static str {
        match self {
            SkillScope::Bundled => "bundled",
            SkillScope::User => "user",
            SkillScope::Workspace => "workspace",
        }
    }

    /// Parse the wire label back into a scope. `None` for unknown labels.
    pub fn parse(label: &str) -> Option<Self> {
        match label {
            "bundled" => Some(SkillScope::Bundled),
            "user" => Some(SkillScope::User),
            "workspace" => Some(SkillScope::Workspace),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    /// Optional distilled one-liner. When absent
    /// the UI/autocomplete falls back to `description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    /// Optional extra "when to use" guidance surfaced alongside the
    /// description in the model brief.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    /// Keyword triggers (OpenHands microagent parity / OxAgent extension): when
    /// any of these substrings appears in an incoming user message, the harness
    /// injects this skill's instructions into the workspace brief automatically
    /// — no `skill_load` call required from the model. Sits alongside the
    /// description-based model self-trigger; does not replace it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<String>,
    /// Whether the skill's one-liner is advertised in the model brief's
    /// "Available Agent Skills" listing. `false` keeps the skill out of that
    /// listing while it stays fully usable: `skill_load` loads it by name and
    /// keyword triggers still auto-inject it. Intended for narrow skills that
    /// would otherwise spend brief budget on tasks they should not serve;
    /// default `true`.
    #[serde(default = "default_advertise")]
    pub advertise: bool,
    /// User-invocation-only policy (dsh/ZCode `disable-model-invocation`
    /// parity): `true` removes the skill from every model-facing channel —
    /// the brief listing, the trigger auto-inject, and `skill_load` — while
    /// `/skill`, the CLI, and the gateway Skills tab keep working. Strictly
    /// stronger than `advertise: false`, which only leaves the listing.
    /// Default `false`.
    #[serde(
        default,
        rename = "disable-model-invocation",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub disable_model_invocation: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    pub package_hash: String,
    /// Where this copy was discovered. Defaults to [`SkillScope::Workspace`] so
    /// a freshly created single-scope summary (the historical behavior) keeps
    /// the workspace scope without every legacy caller setting it.
    #[serde(default)]
    pub scope: SkillScope,
    /// When this skill is shadowed by a higher-precedence copy at another
    /// scope, this names the winning scope so the UI can grey it out. `None`
    /// for the active (loadable) copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<SkillScope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDocument {
    pub summary: SkillSummary,
    pub instructions: String,
}

/// A package that was discovered but could not be loaded: the name it was
/// found under and why it failed.
///
/// One broken file must not take the rest of the catalog down. A skill whose
/// frontmatter does not parse is its own state — the operator's own file,
/// with a typo in it, would otherwise hide every other skill. The broken
/// package is named, with its reason, and the rest of the catalog stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenSkill {
    /// The name the package was discovered under (its directory name).
    pub name: String,
    /// Where the broken package was found.
    pub scope: SkillScope,
    /// Why it could not be loaded — the parse error, the name mismatch, the
    /// empty body.
    pub reason: String,
}

/// Validated input for creating or rewriting a skill package. Carries every
/// field needed to assemble a `SKILL.md` on disk; the `package_hash`,
/// `scope`, and `shadowed_by` are catalog-only concerns and computed by the
/// catalog after writing / discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDraft {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<String>,
    /// Whether the assembled package advertises itself in the model brief.
    /// Default `true`; see [`SkillSummary::advertise`].
    #[serde(default = "default_advertise")]
    pub advertise: bool,
    /// User-invocation-only policy for the assembled package; see
    /// [`SkillSummary::disable_model_invocation`]. Default `false`.
    #[serde(
        default,
        rename = "disable-model-invocation",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub disable_model_invocation: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    pub instructions: String,
}

impl SkillDraft {
    /// Validate every field against the same rules the discovery parser
    /// enforces, so a freshly written package is always discoverable.
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        if self.description.trim().is_empty() || self.description.len() > MAX_DESCRIPTION_BYTES {
            return Err(skill_error(format!(
                "skill description must contain 1 to {MAX_DESCRIPTION_BYTES} bytes"
            )));
        }
        validate_optional_string("short-description", self.short_description.as_deref())?;
        if let Some(short) = &self.short_description {
            if short.len() > MAX_SHORT_DESCRIPTION_BYTES {
                return Err(skill_error(format!(
                    "short-description must be at most {MAX_SHORT_DESCRIPTION_BYTES} bytes"
                )));
            }
        }
        validate_optional_string("when_to_use", self.when_to_use.as_deref())?;
        if let Some(when) = &self.when_to_use {
            if when.len() > MAX_WHEN_TO_USE_BYTES {
                return Err(skill_error(format!(
                    "when_to_use must be at most {MAX_WHEN_TO_USE_BYTES} bytes"
                )));
            }
        }
        validate_optional_string("license", self.license.as_deref())?;
        validate_optional_string("compatibility", self.compatibility.as_deref())?;
        validate_triggers(&self.triggers)?;
        if self.instructions.trim().is_empty() {
            return Err(skill_error(format!(
                "skill '{}' must contain Markdown instructions",
                self.name
            )));
        }
        if assemble_skill_md(self).len() > MAX_SKILL_FILE_BYTES as usize {
            return Err(skill_error(format!(
                "assembled SKILL.md exceeds the {MAX_SKILL_FILE_BYTES}-byte limit"
            )));
        }
        Ok(())
    }

    /// Parse a complete `SKILL.md` string (YAML frontmatter + instructions
    /// body) into a draft. Used by seeding, which ships canonical packages as
    /// bundled `.md` files and writes them back through the normal create
    /// path so the on-disk result is always discoverable.
    pub fn from_skill_md(contents: &str) -> Result<Self> {
        let (frontmatter, instructions) = split_frontmatter(contents)?;
        let summary = parse_frontmatter(&frontmatter, "SKILL.md")?;
        Ok(SkillDraft {
            name: summary.name,
            description: summary.description,
            short_description: summary.short_description,
            when_to_use: summary.when_to_use,
            license: summary.license,
            compatibility: summary.compatibility,
            triggers: summary.triggers,
            advertise: summary.advertise,
            disable_model_invocation: summary.disable_model_invocation,
            metadata: summary.metadata,
            instructions,
        })
    }
}

#[derive(Debug, Clone)]
struct SkillPackage {
    summary: SkillSummary,
    root: PathBuf,
}

/// An immutable catalog discovered from one or more precedence-ordered skill
/// roots. [`SkillCatalog::discover`] is the historical single-root
/// (workspace-only) path used by benchmark isolation; the runtime, gateway,
/// CLI, and desktop use [`SkillCatalog::discover_all`] to fold in the bundled
/// and user scopes.
///
/// Callers choose the roots, so benchmark runs can still point this at an
/// isolated fixture (passing only a workspace root). No database records are
/// consulted — enabled state is layered on by the caller via
/// [`SkillCatalog::filter_enabled`].
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    packages: BTreeMap<String, SkillPackage>,
    /// Every discovered copy keyed by `name`, grouped by scope. Populated by
    /// [`SkillCatalog::discover_all`]; single-root discovery keeps a single
    /// entry per name. Used by the UI to show shadowed copies.
    copies: BTreeMap<String, Vec<SkillPackage>>,
    /// Packages that were discovered but could not be loaded. One broken
    /// file is its own state, not a gap in the listing: the rest of the
    /// catalog stands and the broken one is named with its reason.
    broken: Vec<BrokenSkill>,
}

impl SkillCatalog {
    /// Discover packages from the workspace skills root only. Backwards-
    /// compatible single-scope path — benchmark isolation and every legacy
    /// caller still work unchanged. Each discovered summary is tagged
    /// [`SkillScope::Workspace`].
    pub fn discover(workspace: &Path) -> Result<Self> {
        Self::discover_at(&workspace.join(SKILLS_PATH), SkillScope::Workspace)
    }

    /// Discover packages across bundled, user, and workspace scopes (lowest →
    /// highest precedence). A higher-precedence scope shadows a same-named
    /// skill: the active catalog (`list`/`load`) only ever serves the
    /// highest-precedence copy, while `copies` retains every discovered copy
    /// (tagged `shadowed_by`) so the UI can render greyed-out alternates.
    ///
    /// `bundled_root`/`user_root` of `None` skip that scope. The workspace
    /// root is derived from `workspace` (never `None`), matching the
    /// historical single-root contract.
    pub fn discover_all(
        workspace: &Path,
        bundled_root: Option<&Path>,
        user_root: Option<&Path>,
    ) -> Result<Self> {
        let mut copies: BTreeMap<String, Vec<SkillPackage>> = BTreeMap::new();
        // The packages that could not be loaded, across every scope: one
        // broken file is named, and the rest of the catalog stands.
        let mut broken: Vec<BrokenSkill> = Vec::new();
        // Lowest precedence first so later scopes overwrite on insertion.
        for (root, scope) in [
            bundled_root.map(|root| (root, SkillScope::Bundled)),
            user_root.map(|root| (root, SkillScope::User)),
            Some((&workspace.join(SKILLS_PATH), SkillScope::Workspace)),
        ]
        .into_iter()
        .flatten()
        {
            let scoped = Self::discover_at(root, scope)?;
            for (name, package) in scoped.packages {
                copies.entry(name).or_default().push(package);
            }
            broken.extend(scoped.broken);
        }

        // Resolve shadowing: within each name the highest scope wins; the rest
        // are tagged with the winner's scope. Iterate over owned entries so we
        // can mutate copies in place before extracting the winner.
        let mut packages = BTreeMap::new();
        let mut sorted: BTreeMap<String, Vec<SkillPackage>> = BTreeMap::new();
        for (name, mut found) in copies {
            // `found` is pushed in ascending precedence order, so the last
            // element is the highest-precedence copy.
            found.sort_by_key(|p| p.summary.scope);
            let winner_scope = found
                .last()
                .expect("at least one copy per name")
                .summary
                .scope;
            for package in found.iter_mut() {
                if package.summary.scope != winner_scope {
                    package.summary.shadowed_by = Some(winner_scope);
                }
            }
            let winner = found.last().expect("at least one copy per name").clone();
            packages.insert(name.clone(), winner);
            sorted.insert(name, found);
        }
        Ok(Self {
            packages,
            copies: sorted,
            broken,
        })
    }

    /// Discover packages from an arbitrary skills root. Used by `import`,
    /// where the source lives outside the workspace, by [`discover`], and as
    /// one scope's contribution to [`discover_all`]. Every discovered summary
    /// is tagged `scope` (defaults to [`SkillScope::Workspace`] for the
    /// historical single-root callers, but [`discover_all`] passes each
    /// scope's label).
    fn discover_at(skills_root: &Path, scope: SkillScope) -> Result<Self> {
        if !skills_root.exists() {
            return Ok(Self::default());
        }
        // The skills root itself may be a symlink (common for the user scope:
        // `~/.agents/skills` is frequently symlinked into a dotfiles repo, as
        // document). Resolve it to its target and require that to
        // be a real directory; only symlinked *contents* within a package are
        // rejected (the per-entry and resource-path checks below).
        let resolved_root = skills_root
            .canonicalize()
            .unwrap_or_else(|_| skills_root.to_path_buf());
        if !resolved_root.is_dir() {
            return Err(skill_error(format!(
                "{} must be a directory",
                skills_root.display()
            )));
        }

        let mut packages = BTreeMap::new();
        let mut broken = Vec::new();
        for entry in fs::read_dir(&resolved_root)? {
            let entry = entry?;
            let path = entry.path();
            let file_name = entry.file_name();
            let Some(directory_name) = file_name.to_str() else {
                // A name the filesystem cannot spell is not a package anyone
                // can address; skip it rather than fail the whole scope.
                continue;
            };
            if directory_name.starts_with('.') {
                continue;
            }
            if entry.file_type()?.is_symlink() || !entry.file_type()?.is_dir() {
                broken.push(BrokenSkill {
                    name: directory_name.to_string(),
                    scope,
                    reason: format!(
                        "skill catalog entries must be directories, not {}",
                        path.display()
                    ),
                });
                continue;
            }
            // One package's failure is its own state: the rest of the
            // catalog stands, and the broken one is named with its reason.
            let package = (|| -> Result<SkillPackage> {
                validate_name(directory_name)?;
                let (frontmatter, instructions) = read_skill_file(&path.join(SKILL_FILE))?;
                let mut summary = parse_frontmatter(&frontmatter, directory_name)?;
                if summary.name != directory_name {
                    return Err(skill_error(format!(
                        "skill name '{}' must match directory '{}'",
                        summary.name, directory_name
                    )));
                }
                if instructions.trim().is_empty() {
                    return Err(skill_error(format!(
                        "skill '{}' must contain Markdown instructions",
                        summary.name
                    )));
                }
                summary.scope = scope;
                summary.package_hash = hash_package(&path)?;
                Ok(SkillPackage {
                    summary,
                    root: path,
                })
            })();
            match package {
                Ok(package) => {
                    let name = package.summary.name.clone();
                    match packages.entry(name.clone()) {
                        std::collections::btree_map::Entry::Occupied(_) => {
                            broken.push(BrokenSkill {
                                name: name.clone(),
                                scope,
                                reason: format!("duplicate skill '{name}'"),
                            });
                        }
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(package);
                        }
                    }
                }
                Err(error) => broken.push(BrokenSkill {
                    name: directory_name.to_string(),
                    scope,
                    reason: reason_of(&error),
                }),
            }
        }
        // Single-scope discovery has no shadowing — populate `copies` with a
        // singleton per name so the UI surface is uniform regardless of how
        // the catalog was built.
        let copies = packages
            .iter()
            .map(|(name, package)| (name.clone(), vec![package.clone()]))
            .collect();
        Ok(Self {
            packages,
            copies,
            broken,
        })
    }

    /// Returns sorted discovery metadata (active copies only) without loading
    /// skill instructions.
    pub fn list(&self) -> Vec<&SkillSummary> {
        self.packages
            .values()
            .map(|package| &package.summary)
            .collect()
    }

    /// Serializable summaries of every discovered copy (active + shadowed) —
    /// the shape the gateway/UI consumes. Sorted by name then scope.
    pub fn all_copy_summaries(&self) -> Vec<SkillSummary> {
        self.copies
            .values()
            .flat_map(|group| group.iter().map(|p| p.summary.clone()))
            .collect()
    }

    /// The packages that were discovered but could not be loaded, with the
    /// reason each one failed. A broken package is its own state, not a gap
    /// in the listing: the operator sees which file broke.
    pub fn broken_skills(&self) -> &[BrokenSkill] {
        &self.broken
    }

    pub fn load(&self, name: &str) -> Result<SkillDocument> {
        // A broken package answers with its reason, not with "unknown
        // skill": the operator asked for a skill that exists, and the file
        // that broke is the answer.
        if let Some(broken) = self.broken.iter().find(|entry| entry.name == name) {
            return Err(skill_error(format!(
                "skill '{}' could not be loaded: {}",
                broken.name, broken.reason
            )));
        }
        let package = self.package(name)?;
        verify_package(package)?;
        let (_, instructions) = read_skill_file(&package.root.join(SKILL_FILE))?;
        Ok(SkillDocument {
            summary: package.summary.clone(),
            instructions,
        })
    }

    /// Reads a package resource after rejecting absolute paths, traversal, and
    /// every symlink component. Scripts are data here; execution remains subject
    /// to the command tool's policy.
    pub fn read_resource(&self, name: &str, relative_path: &Path) -> Result<Vec<u8>> {
        let package = self.package(name)?;
        verify_package(package)?;
        let path = safe_resource_path(&package.root, relative_path)?;
        Ok(fs::read(path)?)
    }

    fn package(&self, name: &str) -> Result<&SkillPackage> {
        validate_name(name)?;
        self.packages
            .get(name)
            .ok_or_else(|| skill_error(format!("unknown skill '{name}'")))
    }

    /// Create a new skill package on disk under `<workspace>/.agents/skills`.
    /// Errors if the name already exists. Returns the freshly discovered
    /// summary (with a real `package_hash`).
    pub fn create(workspace: &Path, draft: &SkillDraft) -> Result<SkillSummary> {
        draft.validate()?;
        let root = workspace.join(SKILLS_PATH).join(&draft.name);
        if root.exists() {
            return Err(skill_error(format!(
                "skill '{}' already exists; use update or delete first",
                draft.name
            )));
        }
        write_skill_file(&root, draft)?;
        reimport_one(&root, SkillScope::Workspace)
    }

    /// Rewrite an existing skill's `SKILL.md`. The draft's `name` must match
    /// `name` (rename is delete + create; kept out of scope here). Returns the
    /// updated summary.
    pub fn update(workspace: &Path, name: &str, draft: &SkillDraft) -> Result<SkillSummary> {
        if name != draft.name {
            return Err(skill_error(
                "skill name cannot be changed via update; delete and recreate",
            ));
        }
        draft.validate()?;
        let root = workspace.join(SKILLS_PATH).join(name);
        if !root.is_dir() {
            return Err(skill_error(format!("unknown skill '{name}'")));
        }
        write_skill_file(&root, draft)?;
        reimport_one(&root, SkillScope::Workspace)
    }

    /// Remove a skill package from disk. Returns `true` if a package existed.
    pub fn delete(workspace: &Path, name: &str) -> Result<bool> {
        validate_name(name)?;
        let root = workspace.join(SKILLS_PATH).join(name);
        if !root.exists() {
            return Ok(false);
        }
        reject_symlink(&root)?;
        if !root.is_dir() {
            return Err(skill_error(format!(
                "{} is not a skill package directory",
                root.display()
            )));
        }
        fs::remove_dir_all(&root).map_err(|error| {
            skill_error(format!(
                "failed to remove skill '{}': {error}",
                root.display()
            ))
        })?;
        Ok(true)
    }

    /// Import skill packages discovered at `source` (a skills root, i.e. a
    /// directory of `<name>/SKILL.md` packages — the same shape as
    /// `<workspace>/.agents/skills`) into `<workspace>/.agents/skills`. By
    /// default skips name collisions; `force` overwrites them. Returns each
    /// adopted package's summary.
    pub fn import(workspace: &Path, source: &Path, force: bool) -> Result<Vec<SkillSummary>> {
        let source_catalog = Self::discover_at(source, SkillScope::Workspace)?;
        if source_catalog.packages.is_empty() {
            return Err(skill_error(format!(
                "no skill packages found at {}",
                source.display()
            )));
        }

        let dest_root = workspace.join(SKILLS_PATH);
        if !dest_root.exists() {
            fs::create_dir_all(&dest_root)?;
        }
        reject_symlink(&dest_root)?;
        if !dest_root.is_dir() {
            return Err(skill_error(format!(
                "{} must be a directory",
                dest_root.display()
            )));
        }

        let mut imported = Vec::new();
        for package in source_catalog.packages.values() {
            let dest = dest_root.join(&package.summary.name);
            if dest.exists() {
                if !force {
                    continue;
                }
                reject_symlink(&dest)?;
                fs::remove_dir_all(&dest).map_err(|error| {
                    skill_error(format!(
                        "failed to replace skill '{}': {error}",
                        package.summary.name
                    ))
                })?;
            }
            copy_package(&package.root, &dest)?;
            imported.push(reimport_one(&dest, SkillScope::Workspace)?);
        }
        Ok(imported)
    }
}

/// Write `SKILL.md` into `root`, creating the directory. Atomically replaces
/// the file via a temp sibling + rename so a crashed write never leaves a
/// half-written package that `discover` would reject.
fn write_skill_file(root: &Path, draft: &SkillDraft) -> Result<()> {
    fs::create_dir_all(root)?;
    reject_symlink(root)?;
    let skill_md = root.join(SKILL_FILE);
    let contents = assemble_skill_md(draft);
    let temp = root.join(format!("{SKILL_FILE}.tmp"));
    fs::write(&temp, &contents)?;
    fs::rename(&temp, &skill_md)?;
    Ok(())
}

/// Re-discover a single package after writing it, to return a summary with a
/// real `package_hash` computed from what actually landed on disk.
fn reimport_one(root: &Path, scope: SkillScope) -> Result<SkillSummary> {
    // The label is the package directory name — the identifier the model
    // and the operator know the skill by.
    let label = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("SKILL.md");
    let (frontmatter, _) = read_skill_file(&root.join(SKILL_FILE))?;
    let mut summary = parse_frontmatter(&frontmatter, label)?;
    summary.scope = scope;
    summary.package_hash = hash_package(root)?;
    Ok(summary)
}

/// Recursively copy a package directory. Rejects symlinks at every level so
/// imports can never smuggle out-of-tree content into the catalog.
fn copy_package(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(skill_error(format!(
                "imported skill packages cannot contain symlinks: {}",
                path.display()
            )));
        }
        let target = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_package(&path, &target)?;
        } else if file_type.is_file() {
            if entry.metadata()?.len() > MAX_SKILL_FILE_BYTES {
                return Err(skill_error(format!(
                    "{} exceeds the {MAX_SKILL_FILE_BYTES}-byte limit",
                    path.display()
                )));
            }
            fs::copy(&path, &target)?;
        } else {
            return Err(skill_error(format!(
                "unsupported skill package entry: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Assemble a `SKILL.md` from a draft: YAML frontmatter (recognized keys
/// only) followed by the instructions body. The inverse of
/// `split_frontmatter` + `parse_frontmatter`.
fn assemble_skill_md(draft: &SkillDraft) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", yaml_scalar(&draft.name)));
    out.push_str(&format!(
        "description: {}\n",
        yaml_scalar(&draft.description)
    ));
    if let Some(short) = &draft.short_description {
        out.push_str(&format!("short-description: {}\n", yaml_scalar(short)));
    }
    if let Some(when) = &draft.when_to_use {
        out.push_str(&format!("when_to_use: {}\n", yaml_scalar(when)));
    }
    if let Some(license) = &draft.license {
        out.push_str(&format!("license: {}\n", yaml_scalar(license)));
    }
    if let Some(compatibility) = &draft.compatibility {
        out.push_str(&format!("compatibility: {}\n", yaml_scalar(compatibility)));
    }
    if !draft.triggers.is_empty() {
        out.push_str("triggers:\n");
        for trigger in &draft.triggers {
            out.push_str(&format!("  - {}\n", yaml_scalar(trigger)));
        }
    }
    if !draft.advertise {
        out.push_str("advertise: false\n");
    }
    if draft.disable_model_invocation {
        out.push_str("disable-model-invocation: true\n");
    }
    if !draft.metadata.is_empty() {
        out.push_str("metadata:\n");
        for (key, value) in &draft.metadata {
            out.push_str(&format!("  {}: {}\n", yaml_scalar(key), yaml_scalar(value)));
        }
    }
    out.push_str("---\n\n");
    out.push_str(draft.instructions.trim());
    out
}

/// Quote a scalar for YAML output. Plain values pass through; values that
/// contain characters YAML would misread get double-quoted with escaping.
fn yaml_scalar(value: &str) -> String {
    let needs_quoting = value.is_empty()
        || value.contains([
            ':', '#', '\n', '\r', '"', '\'', '{', '}', '[', ']', ',', '&', '*', '!', '|', '>', '%',
            '@', '`',
        ])
        || value.starts_with([' ', '-', '?'])
        || value.ends_with(' ');
    if needs_quoting {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

fn validate_optional_string(field: &str, value: Option<&str>) -> Result<()> {
    match value {
        None => Ok(()),
        Some(value) if !value.trim().is_empty() => Ok(()),
        Some(_) => Err(skill_error(format!(
            "'{field}' must be a non-empty string when present"
        ))),
    }
}

fn read_skill_file(path: &Path) -> Result<(String, String)> {
    reject_symlink(path)?;
    let metadata = fs::metadata(path).map_err(|error| {
        skill_error(format!("cannot read required {}: {error}", path.display()))
    })?;
    if !metadata.is_file() {
        return Err(skill_error(format!("{} must be a file", path.display())));
    }
    if metadata.len() > MAX_SKILL_FILE_BYTES {
        return Err(skill_error(format!(
            "{} exceeds the {MAX_SKILL_FILE_BYTES}-byte limit",
            path.display()
        )));
    }
    split_frontmatter(&fs::read_to_string(path)?)
}

fn split_frontmatter(contents: &str) -> Result<(String, String)> {
    let mut lines = contents.split_inclusive('\n');
    if lines.next().map(trim_line_end) != Some("---") {
        return Err(skill_error("SKILL.md must begin with YAML frontmatter"));
    }

    let mut frontmatter = String::new();
    let mut consumed = contents.len();
    let mut offset = contents
        .find('\n')
        .map_or(contents.len(), |index| index + 1);
    for line in lines {
        if trim_line_end(line) == "---" {
            consumed = offset + line.len();
            break;
        }
        frontmatter.push_str(line);
        offset += line.len();
    }
    if consumed == contents.len() && !contents.ends_with("---") {
        return Err(skill_error("SKILL.md frontmatter is not terminated"));
    }
    if frontmatter.trim().is_empty() {
        return Err(skill_error("SKILL.md frontmatter is empty"));
    }
    Ok((frontmatter, contents[consumed..].trim().to_string()))
}

fn trim_line_end(line: &str) -> &str {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line)
}

fn parse_frontmatter(frontmatter: &str, label: &str) -> Result<SkillSummary> {
    let documents = YamlLoader::load_from_str(frontmatter)
        .map_err(|error| skill_error(format!("invalid SKILL.md YAML in '{label}': {error}")))?;
    if documents.len() != 1 {
        return Err(skill_error(format!(
            "SKILL.md frontmatter in '{label}' must contain one YAML document"
        )));
    }
    let mapping = documents[0].as_hash().ok_or_else(|| {
        skill_error(format!(
            "SKILL.md frontmatter in '{label}' must be a mapping"
        ))
    })?;

    // Permissive model: unknown keys are silently
    // ignored rather than rejected. This lets any standard SKILL.md drop in,
    // including plugin skills that carry provider-specific frontmatter. The
    // recognized keys consumed below: name, description, short-description,
    // when_to_use, license, compatibility, triggers, advertise, metadata.

    let name = required_string(mapping, "name")?;
    validate_name(&name)?;
    let description = required_string(mapping, "description")?;
    if description.trim().is_empty() || description.len() > MAX_DESCRIPTION_BYTES {
        return Err(skill_error(format!(
            "skill description must contain 1 to {MAX_DESCRIPTION_BYTES} bytes"
        )));
    }

    let mut triggers = Vec::new();
    if let Some(value) = mapping.get(&Yaml::String("triggers".to_string())) {
        triggers = match value {
            Yaml::Null => Vec::new(),
            Yaml::Array(values) => values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::trim)
                        .filter(|trigger| !trigger.is_empty())
                        .map(ToString::to_string)
                        .ok_or_else(|| {
                            skill_error("'triggers' must be a list of non-empty strings")
                        })
                })
                .collect::<Result<Vec<_>>>()?,
            Yaml::String(value) => value
                .split(',')
                .map(str::trim)
                .filter(|trigger| !trigger.is_empty())
                .map(ToString::to_string)
                .collect(),
            _ => {
                return Err(skill_error(
                    "'triggers' must be a list of keywords or a comma-separated string",
                ));
            }
        };
    }
    validate_triggers(&triggers)?;

    let advertise = match mapping.get(&Yaml::String("advertise".to_string())) {
        None | Some(Yaml::Null) => true,
        Some(Yaml::Boolean(value)) => *value,
        Some(_) => return Err(skill_error("'advertise' must be a boolean")),
    };

    let disable_model_invocation =
        match mapping.get(&Yaml::String("disable-model-invocation".to_string())) {
            None | Some(Yaml::Null) => false,
            Some(Yaml::Boolean(value)) => *value,
            Some(_) => {
                return Err(skill_error("'disable-model-invocation' must be a boolean"));
            }
        };

    Ok(SkillSummary {
        name,
        description,
        short_description: optional_string(mapping, "short-description")?,
        when_to_use: optional_string(mapping, "when_to_use")?,
        license: optional_string(mapping, "license")?,
        compatibility: optional_string(mapping, "compatibility")?,
        triggers,
        advertise,
        disable_model_invocation,
        metadata: metadata_mapping(mapping)?,
        package_hash: String::new(),
        scope: SkillScope::Workspace,
        shadowed_by: None,
    })
}

/// Default for the `advertise` frontmatter key and the matching summary and
/// draft fields: a skill is listed in the model brief unless it opts out.
fn default_advertise() -> bool {
    true
}

fn required_string(mapping: &yaml_rust2::yaml::Hash, key: &str) -> Result<String> {
    optional_string(mapping, key)?.ok_or_else(|| skill_error(format!("missing '{key}' field")))
}

fn optional_string(mapping: &yaml_rust2::yaml::Hash, key: &str) -> Result<Option<String>> {
    match mapping.get(&Yaml::String(key.to_string())) {
        None | Some(Yaml::Null) => Ok(None),
        Some(Yaml::String(value)) if !value.trim().is_empty() => Ok(Some(value.clone())),
        Some(_) => Err(skill_error(format!("'{key}' must be a non-empty string"))),
    }
}

fn metadata_mapping(mapping: &yaml_rust2::yaml::Hash) -> Result<BTreeMap<String, String>> {
    let Some(value) = mapping.get(&Yaml::String("metadata".to_string())) else {
        return Ok(BTreeMap::new());
    };
    let values = value
        .as_hash()
        .ok_or_else(|| skill_error("'metadata' must be a string-to-string mapping"))?;
    values
        .iter()
        .map(|(key, value)| {
            let key = key
                .as_str()
                .ok_or_else(|| skill_error("metadata keys must be strings"))?;
            let value = value
                .as_str()
                .ok_or_else(|| skill_error("metadata values must be strings"))?;
            Ok((key.to_string(), value.to_string()))
        })
        .collect()
}

fn validate_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= MAX_NAME_BYTES
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !name.contains("--");
    if valid {
        Ok(())
    } else {
        Err(skill_error(format!(
            "invalid skill name '{name}': use 1-{MAX_NAME_BYTES} lowercase letters, digits, and single hyphens"
        )))
    }
}

fn validate_triggers(triggers: &[String]) -> Result<()> {
    if triggers.len() > MAX_TRIGGERS {
        return Err(skill_error(format!(
            "skills may declare at most {MAX_TRIGGERS} trigger keywords"
        )));
    }
    for trigger in triggers {
        if trigger.trim().is_empty() {
            return Err(skill_error("trigger keywords must be non-empty"));
        }
        if trigger.len() > MAX_TRIGGER_BYTES {
            return Err(skill_error(format!(
                "trigger keywords must be at most {MAX_TRIGGER_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

fn hash_package(root: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    if files.len() > MAX_PACKAGE_FILES {
        return Err(skill_error(format!(
            "skill package exceeds the {MAX_PACKAGE_FILES}-file limit"
        )));
    }

    let total = files
        .iter()
        .try_fold(0_u64, |total, (_, _, size)| total.checked_add(*size))
        .ok_or_else(|| skill_error("skill package size overflow"))?;
    if total > MAX_PACKAGE_BYTES {
        return Err(skill_error(format!(
            "skill package exceeds the {MAX_PACKAGE_BYTES}-byte limit"
        )));
    }

    let mut hash = Sha256::new();
    hash.update(b"oxmark-agent-skill-v1\0");
    for (relative, path, _) in files {
        let contents = fs::read(path)?;
        hash.update((relative.len() as u64).to_be_bytes());
        hash.update(relative.as_bytes());
        hash.update((contents.len() as u64).to_be_bytes());
        hash.update(contents);
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn verify_package(package: &SkillPackage) -> Result<()> {
    if hash_package(&package.root)? != package.summary.package_hash {
        return Err(skill_error(format!(
            "skill '{}' changed after discovery; rediscover the catalog",
            package.summary.name
        )));
    }
    Ok(())
}

fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<(String, PathBuf, u64)>,
) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(skill_error(format!(
                "skill packages cannot contain symlinks: {}",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_files(root, &path, files)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(root).expect("walk remains under root");
            let normalized = relative
                .components()
                .map(|component| component.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| {
                    skill_error(format!(
                        "resource path is not valid UTF-8: {}",
                        path.display()
                    ))
                })?
                .join("/");
            files.push((normalized, path, entry.metadata()?.len()));
        } else {
            return Err(skill_error(format!(
                "unsupported skill package entry: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn safe_resource_path(root: &Path, relative_path: &Path) -> Result<PathBuf> {
    if relative_path.as_os_str().is_empty()
        || relative_path.is_absolute()
        || relative_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(skill_error(
            "resource path must be a normalized relative path",
        ));
    }

    let mut current = root.to_path_buf();
    for component in relative_path.components() {
        let Component::Normal(component) = component else {
            unreachable!();
        };
        current.push(component);
        reject_symlink(&current)?;
    }
    if !current.is_file() {
        return Err(skill_error(format!(
            "skill resource does not exist: {}",
            relative_path.display()
        )));
    }
    Ok(current)
}

fn reject_symlink(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(skill_error(format!(
            "symlinks are not allowed: {}",
            path.display()
        )));
    }
    Ok(())
}

fn skill_error(message: impl Into<String>) -> Error {
    Error::Agent(format!("Agent Skill: {}", message.into()))
}

/// A package's reason, without the crate's own error wrapper. The wrapper
/// ("Agent error: Agent Skill: …") is for a failed call; a broken package's
/// reason is a fact about a file, and it reads as one.
fn reason_of(error: &Error) -> String {
    let message = match error {
        Error::Agent(inner) => inner.clone(),
        other => other.to_string(),
    };
    message
        .strip_prefix("Agent Skill: ")
        .unwrap_or(&message)
        .to_string()
}

// ──────────────────────────── Bundled roots ────────────────────────────
//
// The bundled-scope machinery stays — the runtime still resolves and scans
// a read-only bundled root under the config dir (lowest precedence, shadowed
// by any user/workspace copy of the same name) — but the product ships no
// bundled packages by design: operator skills live in the user scope
// (`~/.agents/skills`), sourced from the operator's dotfiles.
// [`materialize_bundled`] writes each bundled package only when absent, so
// operator edits to a materialized copy are never overwritten, and drops a
// package directory the shipped list does not name.

/// The bundled skill packages: `(name, description, SKILL.md body)`. Empty by
/// policy: code-review, git-hygiene, and ios-simulator-loop live in the
/// operator's dotfiles instead, because a usage audit measured 1-4 loads each
/// across seven weeks. The scope machinery is retained, so a future bundle is
/// a one-entry change.
pub const BUNDLED_SKILLS: &[(&str, &str, &str)] = &[];

/// Materialize the bundled skill packages into `dest` (a skills root, i.e. a
/// directory of `<name>/SKILL.md` packages). The root mirrors the shipped list:
/// a shipped package is written only when absent, so a materialized copy the
/// operator has edited is preserved, and a package directory the list does not
/// name is removed. A best-effort, idempotent operation — a failure for one
/// package is skipped rather than failing startup (the caller logs the
/// aggregate result).
pub fn materialize_bundled(dest: &Path) -> Result<()> {
    materialize_packages(dest, BUNDLED_SKILLS)
}

/// Reconcile `dest` against the `(name, description, body)` packages this
/// binary ships. Split from [`materialize_bundled`] so the write-once and
/// prune behavior stays testable against a local package list.
fn materialize_packages(dest: &Path, packages: &[(&str, &str, &str)]) -> Result<()> {
    if !dest.exists() {
        fs::create_dir_all(dest)?;
    }
    prune_unshipped_packages(dest, packages);
    for (name, _description, body_md) in packages {
        let package_dir = dest.join(name);
        if package_dir.join(SKILL_FILE).exists() {
            continue;
        }
        // Best-effort: a single package's write failure must not block startup.
        let _ = fs::create_dir_all(&package_dir)
            .and_then(|()| fs::write(package_dir.join(SKILL_FILE), body_md));
    }
    Ok(())
}

/// Remove package directories in `dest` that `packages` does not name. The
/// bundled root mirrors the shipped list — it is app-owned and read-only by
/// contract — so an unlisted directory there is not a discovery input. Entries
/// are read without following symlinks: a symlinked package is operator wiring,
/// not materialized output, and stays.
fn prune_unshipped_packages(dest: &Path, packages: &[(&str, &str, &str)]) {
    let Ok(entries) = fs::read_dir(dest) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if packages.iter().any(|(shipped, _, _)| *shipped == name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        // Best-effort like the writes: a failed prune must not block startup.
        let _ = fs::remove_dir_all(entry.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use tempfile::tempdir;

    fn write_skill(workspace: &Path, name: &str, description: &str) -> PathBuf {
        let root = workspace.join(SKILLS_PATH).join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(SKILL_FILE),
            format!(
                "---\nname: {name}\ndescription: {description}\nmetadata:\n  owner: evaluation\n---\n\n# Instructions\n\nUse the primitive tools.\n"
            ),
        )
        .unwrap();
        root
    }

    /// Write a skill at an explicit scope root (`bundled`/`user`/`workspace`).
    /// The description is embedded in the body so tests can distinguish which
    /// scope's copy actually loaded.
    fn write_skill_at(root: &Path, name: &str, description: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(SKILL_FILE),
            format!(
                "---\nname: {name}\ndescription: {description}\n---\n\n# Instructions\n\n{description}\n"
            ),
        )
        .unwrap();
        dir
    }

    #[test]
    fn discovers_sorted_metadata_and_loads_on_demand() {
        let workspace = tempdir().unwrap();
        write_skill(workspace.path(), "second-skill", "Second skill");
        write_skill(workspace.path(), "first-skill", "First skill");

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let summaries = catalog.list();
        assert_eq!(summaries[0].name, "first-skill");
        assert_eq!(summaries[1].name, "second-skill");
        assert_eq!(summaries[0].metadata["owner"], "evaluation");
        assert_eq!(summaries[0].scope, SkillScope::Workspace);
        assert!(summaries[0].package_hash.starts_with("sha256:"));

        let document = catalog.load("first-skill").unwrap();
        assert!(document.instructions.contains("Use the primitive tools."));
    }

    #[test]
    fn package_hash_covers_resources() {
        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "benchmark-audit", "Audit benchmarks");
        fs::create_dir(root.join("references")).unwrap();
        fs::write(root.join("references/checks.md"), "first").unwrap();
        let first = SkillCatalog::discover(workspace.path()).unwrap().list()[0]
            .package_hash
            .clone();

        fs::write(root.join("references/checks.md"), "second").unwrap();
        let second = SkillCatalog::discover(workspace.path()).unwrap().list()[0]
            .package_hash
            .clone();
        assert_ne!(first, second);
    }

    #[test]
    fn rejects_package_changes_after_discovery() {
        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "benchmark-audit", "Audit benchmarks");
        fs::create_dir(root.join("references")).unwrap();
        fs::write(root.join("references/checks.md"), "first").unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();

        fs::write(root.join("references/checks.md"), "second").unwrap();
        assert!(catalog.load("benchmark-audit").is_err());
        assert!(catalog
            .read_resource("benchmark-audit", Path::new("references/checks.md"))
            .is_err());
    }

    #[test]
    fn name_mismatch_still_rejects_but_unknown_frontmatter_is_ignored() {
        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "benchmark-audit", "Audit benchmarks");
        // A name/directory mismatch is still refused — the package is
        // broken, and the catalog names it instead of serving it under a
        // name its own frontmatter contradicts.
        fs::write(
            root.join(SKILL_FILE),
            "---\nname: different-name\ndescription: Audit\n---\nInstructions\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert!(catalog.list().is_empty());
        assert_eq!(catalog.broken_skills().len(), 1);
        let broken = &catalog.broken_skills()[0];
        assert_eq!(broken.name, "benchmark-audit");
        assert!(broken.reason.contains("must match directory"), "{broken:?}");
        assert!(catalog.load("benchmark-audit").is_err());

        // Unknown frontmatter keys are now ignored (permissive model), so the
        // same package drops in fine.
        fs::write(
            root.join(SKILL_FILE),
            "---\nname: benchmark-audit\ndescription: Audit\nautomatic: true\nversion: 2\n---\nInstructions\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert_eq!(catalog.list().len(), 1);
        assert!(catalog.broken_skills().is_empty());
    }

    #[test]
    fn short_description_and_when_to_use_round_trip() {
        let workspace = tempdir().unwrap();
        let root = workspace.path().join(SKILLS_PATH).join("rich-skill");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(SKILL_FILE),
            "---\nname: rich-skill\ndescription: Long description.\nshort-description: Short.\nwhen_to_use: When X.\n---\nBody.\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let summary = catalog.list()[0];
        assert_eq!(summary.short_description.as_deref(), Some("Short."));
        assert_eq!(summary.when_to_use.as_deref(), Some("When X."));
    }

    #[test]
    fn advertise_defaults_to_true_and_parses_explicit_false() {
        let workspace = tempdir().unwrap();
        let plain = write_skill(workspace.path(), "plain-skill", "Plain skill");
        fs::write(
            plain.join(SKILL_FILE),
            "---\nname: plain-skill\ndescription: Plain skill\n---\nBody.\n",
        )
        .unwrap();
        let quiet = workspace.path().join(SKILLS_PATH).join("quiet-skill");
        fs::create_dir_all(&quiet).unwrap();
        fs::write(
            quiet.join(SKILL_FILE),
            "---\nname: quiet-skill\ndescription: Quiet skill\nadvertise: false\n---\nBody.\n",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let by_name = |name: &str| {
            catalog
                .list()
                .iter()
                .find(|summary| summary.name == name)
                .unwrap()
                .advertise
        };
        assert!(by_name("plain-skill"), "absent key defaults to advertised");
        assert!(!by_name("quiet-skill"), "explicit false is honored");
    }

    #[test]
    fn advertise_rejects_non_boolean() {
        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "bad-skill", "Bad skill");
        fs::write(
            root.join(SKILL_FILE),
            "---\nname: bad-skill\ndescription: Bad skill\nadvertise: sometimes\n---\nBody.\n",
        )
        .unwrap();
        // The package is refused — and refused BY NAME, so the operator can
        // see which file to fix. The catalog itself still stands.
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert!(catalog.list().is_empty());
        assert_eq!(catalog.broken_skills().len(), 1);
        let reason = &catalog.broken_skills()[0].reason;
        assert!(reason.contains("'advertise' must be a boolean"), "{reason}");
    }

    #[test]
    fn advertise_false_survives_draft_assembly_and_reparse() {
        let workspace = tempdir().unwrap();
        let draft = SkillDraft {
            advertise: false,
            ..draft("quiet-skill", "Quiet skill", "Body.\n")
        };
        SkillCatalog::create(workspace.path(), &draft).unwrap();

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert!(!catalog.list()[0].advertise);
    }

    #[test]
    fn resource_access_rejects_traversal() {
        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "benchmark-audit", "Audit benchmarks");
        fs::create_dir(root.join("references")).unwrap();
        fs::write(root.join("references/checks.md"), "checks").unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();

        assert_eq!(
            catalog
                .read_resource("benchmark-audit", Path::new("references/checks.md"))
                .unwrap(),
            b"checks"
        );
        assert!(catalog
            .read_resource("benchmark-audit", Path::new("../secret"))
            .is_err());
        assert!(catalog
            .read_resource("benchmark-audit", Path::new("/tmp/secret"))
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_resources() {
        use std::os::unix::fs::symlink;

        let workspace = tempdir().unwrap();
        let root = write_skill(workspace.path(), "benchmark-audit", "Audit benchmarks");
        symlink("/tmp", root.join("references")).unwrap();
        // The package is never served — the symlinked resource is refused —
        // and the refusal is named, so the operator knows which package to
        // fix. The rest of the catalog still stands.
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert!(catalog.list().is_empty());
        assert_eq!(catalog.broken_skills().len(), 1);
        assert_eq!(catalog.broken_skills()[0].name, "benchmark-audit");
        assert!(catalog.load("benchmark-audit").is_err());
    }

    fn draft(name: &str, description: &str, instructions: &str) -> SkillDraft {
        SkillDraft {
            name: name.to_string(),
            description: description.to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: BTreeMap::new(),
            instructions: instructions.to_string(),
        }
    }

    #[test]
    fn invocation_policy_parses_from_frontmatter_and_survives_a_rewrite() {
        // dsh/ZCode `disable-model-invocation` parity: the operator authors
        // the key; the model never sees or loads the skill, while user
        // invocation is untouched. Parse reads it; assemble writes it back.
        let workspace = tempdir().unwrap();
        let mut operator_skill = draft(
            "operator-runbook",
            "Run the deploy runbook by hand.",
            "# Runbook\n\nManual steps.\n",
        );
        operator_skill.disable_model_invocation = true;
        let summary = SkillCatalog::create(workspace.path(), &operator_skill).unwrap();
        assert!(summary.disable_model_invocation);

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let listed = catalog.list();
        let found = listed
            .iter()
            .find(|skill| skill.name == "operator-runbook")
            .unwrap();
        assert!(found.disable_model_invocation);

        // The assembled file carries the exact upstream key spelling.
        let raw = std::fs::read_to_string(
            workspace
                .path()
                .join(".agents/skills/operator-runbook/SKILL.md"),
        )
        .unwrap();
        assert!(raw.contains("disable-model-invocation: true"), "{raw}");

        // Default stays invocation-allowed: no key, no flag.
        let plain =
            SkillCatalog::create(workspace.path(), &draft("plain-skill", "d", "body\n")).unwrap();
        assert!(!plain.disable_model_invocation);
    }

    #[test]
    fn invocation_policy_key_must_be_a_boolean() {
        // A non-boolean value is a broken package — its own state, named in
        // broken_skills, never a failed discovery for the sibling skills.
        let dir = tempdir().unwrap();
        let root = dir.path().join(".agents/skills/typed-flag");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("SKILL.md"),
            "---\nname: typed-flag\ndescription: d\ndisable-model-invocation: \"yes\"\n---\nbody\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(dir.path()).unwrap();
        assert_eq!(catalog.broken_skills().len(), 1);
        assert!(catalog.broken_skills()[0]
            .reason
            .contains("disable-model-invocation"));
    }

    #[test]
    fn catalog_order_serializes_identically_and_stays_sorted() {
        // The model-facing skill listing sits in the prompt's
        // prefix-stable half, so its order is a wire contract. Two builds
        // over the same packages must serialize identically, and the
        // listing must stay name-sorted — a hash-order regression would
        // shuffle the listing between runs and invalidate cached prefixes.
        let workspace = tempdir().unwrap();
        let user_root = tempdir().unwrap();
        // Created deliberately out of alphabetical order.
        for name in ["zeta-skill", "alpha-skill", "mid-skill"] {
            SkillCatalog::create(workspace.path(), &draft(name, "d", "body\n")).unwrap();
        }
        // A same-named user-scope copy so the wire summaries carry a
        // multi-scope group (active copy shadows the workspace one).
        SkillCatalog::create(user_root.path(), &draft("alpha-skill", "user d", "body\n")).unwrap();

        let first =
            SkillCatalog::discover_all(workspace.path(), None, Some(user_root.path())).unwrap();
        let second =
            SkillCatalog::discover_all(workspace.path(), None, Some(user_root.path())).unwrap();

        let names_first: Vec<&str> = first.list().iter().map(|s| s.name.as_str()).collect();
        let names_second: Vec<&str> = second.list().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names_first, names_second,
            "two builds must list identically"
        );
        let mut sorted_names = names_first.clone();
        sorted_names.sort_unstable();
        assert_eq!(names_first, sorted_names, "the listing must be name-sorted");

        let wire_first = serde_json::to_string(&first.all_copy_summaries()).unwrap();
        let wire_second = serde_json::to_string(&second.all_copy_summaries()).unwrap();
        assert_eq!(
            wire_first, wire_second,
            "the wire summaries must serialize identically across builds"
        );
        let summary_names: Vec<String> = first
            .all_copy_summaries()
            .iter()
            .map(|s| s.name.clone())
            .collect();
        let summary_refs: Vec<&str> = summary_names.iter().map(String::as_str).collect();
        let mut sorted_summary_names = summary_refs.clone();
        sorted_summary_names.sort_unstable();
        assert_eq!(
            summary_names, sorted_summary_names,
            "the wire summaries must stay name-sorted"
        );
    }

    #[test]
    fn create_then_discover_then_load_round_trips() {
        let workspace = tempdir().unwrap();
        let summary = SkillCatalog::create(
            workspace.path(),
            &draft(
                "code-review",
                "Review Rust source for formatting and lints.",
                "# Code Review\n\nRun `cargo fmt --all`.\n",
            ),
        )
        .unwrap();
        assert!(summary.package_hash.starts_with("sha256:"));
        assert_eq!(summary.scope, SkillScope::Workspace);

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let summaries = catalog.list();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].name, "code-review");
        assert_eq!(
            summaries[0].description,
            "Review Rust source for formatting and lints."
        );
        let document = catalog.load("code-review").unwrap();
        assert!(document.instructions.contains("Run `cargo fmt --all`."));
    }

    #[test]
    fn create_round_trips_optional_frontmatter_and_metadata() {
        let workspace = tempdir().unwrap();
        let mut d = draft("audited-skill", "Audited skill.", "Do the thing.");
        d.license = Some("MIT".to_string());
        d.compatibility = Some("oxagent>=0.4".to_string());
        d.short_description = Some("Audit.".to_string());
        d.when_to_use = Some("Before shipping.".to_string());
        d.metadata
            .insert("owner".to_string(), "evaluation".to_string());
        SkillCatalog::create(workspace.path(), &d).unwrap();

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let summary = catalog.list()[0];
        assert_eq!(summary.license.as_deref(), Some("MIT"));
        assert_eq!(summary.compatibility.as_deref(), Some("oxagent>=0.4"));
        assert_eq!(summary.short_description.as_deref(), Some("Audit."));
        assert_eq!(summary.when_to_use.as_deref(), Some("Before shipping."));
        assert_eq!(summary.metadata["owner"], "evaluation");
    }

    #[test]
    fn create_rejects_duplicate_name() {
        let workspace = tempdir().unwrap();
        let d = draft("code-review", "Review.", "Body.");
        SkillCatalog::create(workspace.path(), &d).unwrap();
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());
    }

    #[test]
    fn create_rejects_invalid_name_and_oversize_description() {
        let workspace = tempdir().unwrap();
        assert!(
            SkillCatalog::create(workspace.path(), &draft("Bad_Name", "desc", "body")).is_err()
        );
        let oversize = "x".repeat(MAX_DESCRIPTION_BYTES + 1);
        assert!(
            SkillCatalog::create(workspace.path(), &draft("good-name", &oversize, "body")).is_err()
        );
    }

    #[test]
    fn create_rejects_oversize_short_description_and_when_to_use() {
        let workspace = tempdir().unwrap();
        let mut d = draft("good-name", "desc", "body");
        d.short_description = Some("x".repeat(MAX_SHORT_DESCRIPTION_BYTES + 1));
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());
        d.short_description = None;
        d.when_to_use = Some("x".repeat(MAX_WHEN_TO_USE_BYTES + 1));
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());
    }

    #[test]
    fn create_rejects_empty_instructions() {
        let workspace = tempdir().unwrap();
        assert!(
            SkillCatalog::create(workspace.path(), &draft("good-name", "desc", "   \n\n  "))
                .is_err()
        );
    }

    #[test]
    fn triggers_round_trip_through_create_and_discovery() {
        let workspace = tempdir().unwrap();
        let mut d = draft("rust-guidance", "Rust guidance.", "Follow rustfmt.\n");
        d.triggers = vec!["rust".to_string(), "cargo".to_string()];
        SkillCatalog::create(workspace.path(), &d).unwrap();

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        let summary = catalog.list()[0];
        assert_eq!(summary.triggers, vec!["rust", "cargo"]);
        // The assembled frontmatter round-trips through the parser, so the
        // re-imported summary (create's return value) matches discovery.
        let document = catalog.load("rust-guidance").unwrap();
        assert_eq!(document.summary.triggers, vec!["rust", "cargo"]);
        assert!(document.instructions.contains("rustfmt"));
    }

    #[test]
    fn triggers_parse_from_yaml_list_and_comma_scalar() {
        let workspace = tempdir().unwrap();
        let root = workspace.path().join(SKILLS_PATH);
        fs::create_dir_all(root.join("docker-skills")).unwrap();
        fs::write(
            root.join("docker-skills").join(SKILL_FILE),
            "---\nname: docker-skills\ndescription: Docker.\ntriggers:\n  - docker\n  - container\n---\nUse containers.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("compose-skills")).unwrap();
        fs::write(
            root.join("compose-skills").join(SKILL_FILE),
            "---\nname: compose-skills\ndescription: Compose.\ntriggers: docker, compose\n---\nUse compose.\n",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert_eq!(
            catalog.load("docker-skills").unwrap().summary.triggers,
            vec!["docker", "container"]
        );
        assert_eq!(
            catalog.load("compose-skills").unwrap().summary.triggers,
            vec!["docker", "compose"]
        );
    }

    #[test]
    fn triggers_validation_rejects_empty_oversize_many_and_non_strings() {
        let workspace = tempdir().unwrap();
        let mut d = draft("triggered", "Desc.", "Body.");
        d.triggers = vec![String::new()];
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());

        d.triggers = vec!["x".repeat(MAX_TRIGGER_BYTES + 1)];
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());

        d.triggers = vec!["ok".to_string(); MAX_TRIGGERS + 1];
        assert!(SkillCatalog::create(workspace.path(), &d).is_err());

        // A non-string trigger shape is rejected at discovery — the package
        // is refused, by name, and the rest of the catalog stands.
        let root = workspace.path().join(SKILLS_PATH).join("triggered");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(SKILL_FILE),
            "---\nname: triggered\ndescription: Desc.\ntriggers: 42\n---\nBody.\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert!(catalog.list().is_empty());
        assert_eq!(catalog.broken_skills().len(), 1);
        assert_eq!(catalog.broken_skills()[0].name, "triggered");
    }

    #[test]
    fn update_rewrites_body_and_changes_hash() {
        let workspace = tempdir().unwrap();
        SkillCatalog::create(
            workspace.path(),
            &draft("code-review", "Review.", "First body."),
        )
        .unwrap();
        let before = SkillCatalog::discover(workspace.path()).unwrap().list()[0]
            .package_hash
            .clone();

        let updated = SkillCatalog::update(
            workspace.path(),
            "code-review",
            &draft("code-review", "Review thoroughly.", "Second body."),
        )
        .unwrap();
        assert_ne!(updated.package_hash, before);

        let document = SkillCatalog::discover(workspace.path())
            .unwrap()
            .load("code-review")
            .unwrap();
        assert_eq!(document.summary.description, "Review thoroughly.");
        assert!(document.instructions.contains("Second body."));
    }

    #[test]
    fn update_rejects_name_change_and_unknown_skill() {
        let workspace = tempdir().unwrap();
        SkillCatalog::create(workspace.path(), &draft("code-review", "Review.", "Body.")).unwrap();
        assert!(SkillCatalog::update(
            workspace.path(),
            "code-review",
            &draft("different-name", "Review.", "Body.")
        )
        .is_err());
        assert!(SkillCatalog::update(
            workspace.path(),
            "missing",
            &draft("missing", "Review.", "Body.")
        )
        .is_err());
    }

    #[test]
    fn delete_removes_package_and_is_idempotent() {
        let workspace = tempdir().unwrap();
        SkillCatalog::create(workspace.path(), &draft("code-review", "Review.", "Body.")).unwrap();
        assert!(SkillCatalog::delete(workspace.path(), "code-review").unwrap());
        // Second delete reports "not present" without error.
        assert!(!SkillCatalog::delete(workspace.path(), "code-review").unwrap());
        assert!(SkillCatalog::discover(workspace.path())
            .unwrap()
            .list()
            .is_empty());
    }

    #[test]
    fn delete_rejects_traversal() {
        let workspace = tempdir().unwrap();
        assert!(SkillCatalog::delete(workspace.path(), "../escape").is_err());
        assert!(SkillCatalog::delete(workspace.path(), "/tmp/escape").is_err());
    }

    #[test]
    fn import_copies_packages_into_workspace() {
        let external = tempdir().unwrap();
        write_skill(external.path(), "external-audit", "Audit benchmarks.");
        let workspace = tempdir().unwrap();

        let imported =
            SkillCatalog::import(workspace.path(), &external.path().join(SKILLS_PATH), false)
                .unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "external-audit");

        let catalog = SkillCatalog::discover(workspace.path()).unwrap();
        assert_eq!(catalog.list().len(), 1);
        assert_eq!(catalog.list()[0].name, "external-audit");
    }

    #[test]
    fn import_skips_collisions_without_force_and_overwrites_with_force() {
        let external = tempdir().unwrap();
        write_skill(external.path(), "shared-skill", "External body.");
        let source = external.path().join(SKILLS_PATH);
        let workspace = tempdir().unwrap();

        // First import succeeds.
        SkillCatalog::import(workspace.path(), &source, false).unwrap();
        // Modify the external package so its hash changes.
        let external_root = source.join("shared-skill");
        fs::write(
            external_root.join(SKILL_FILE),
            "---\nname: shared-skill\ndescription: External body, revised.\n---\nNew body.\n",
        )
        .unwrap();
        let external_hash = SkillCatalog::discover(external.path()).unwrap().list()[0]
            .package_hash
            .clone();

        // No-force: collision skipped, workspace keeps the old copy.
        let skipped = SkillCatalog::import(workspace.path(), &source, false).unwrap();
        assert!(skipped.is_empty());
        let workspace_hash = SkillCatalog::discover(workspace.path()).unwrap().list()[0]
            .package_hash
            .clone();
        assert_ne!(workspace_hash, external_hash);

        // Force: overwritten.
        let forced = SkillCatalog::import(workspace.path(), &source, true).unwrap();
        assert_eq!(forced.len(), 1);
        let workspace_hash = SkillCatalog::discover(workspace.path()).unwrap().list()[0]
            .package_hash
            .clone();
        assert_eq!(workspace_hash, external_hash);
    }

    #[test]
    fn import_errors_on_empty_source() {
        let empty = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        // An empty skills root (no packages) is rejected.
        let empty_root = empty.path().join(SKILLS_PATH);
        fs::create_dir_all(&empty_root).unwrap();
        assert!(SkillCatalog::import(workspace.path(), &empty_root, false).is_err());
    }

    #[test]
    fn discover_all_shadows_lower_scopes() {
        let workspace = tempdir().unwrap();
        let bundled = tempdir().unwrap();
        let user = tempdir().unwrap();

        // `shared` exists at all three scopes — workspace wins.
        write_skill_at(bundled.path(), "shared", "Bundled copy");
        write_skill_at(user.path(), "shared", "User copy");
        write_skill_at(
            workspace.path().join(SKILLS_PATH).as_path(),
            "shared",
            "Workspace copy",
        );
        // `bundled-only` exists only at bundled.
        write_skill_at(bundled.path(), "bundled-only", "Bundled only");
        // `user-only` exists only at user.
        write_skill_at(user.path(), "user-only", "User only");

        let catalog =
            SkillCatalog::discover_all(workspace.path(), Some(bundled.path()), Some(user.path()))
                .unwrap();

        // Active list: three skills, each the highest-precedence copy.
        let active: HashMap<&str, &SkillSummary> = catalog
            .list()
            .iter()
            .map(|s| (s.name.as_str(), *s))
            .collect();
        assert_eq!(active.len(), 3);
        assert_eq!(active["shared"].scope, SkillScope::Workspace);
        assert_eq!(active["shared"].shadowed_by, None);
        assert_eq!(active["bundled-only"].scope, SkillScope::Bundled);
        assert_eq!(active["user-only"].scope, SkillScope::User);

        // The active `shared` loads the workspace body.
        let doc = catalog.load("shared").unwrap();
        assert!(doc.instructions.contains("Workspace copy"));

        // `all_copy_summaries` exposes the shadowed alternates.
        let copies = catalog.all_copy_summaries();
        let all: HashMap<&str, Vec<&SkillSummary>> =
            copies.iter().fold(HashMap::new(), |mut acc, s| {
                acc.entry(s.name.as_str()).or_default().push(s);
                acc
            });
        assert_eq!(all["shared"].len(), 3);
        assert!(all["shared"].iter().any(
            |s| s.scope == SkillScope::Bundled && s.shadowed_by == Some(SkillScope::Workspace)
        ));
        assert!(all["shared"]
            .iter()
            .any(|s| s.scope == SkillScope::User && s.shadowed_by == Some(SkillScope::Workspace)));
    }

    #[test]
    fn discover_all_without_optional_roots_is_workspace_only() {
        let workspace = tempdir().unwrap();
        write_skill_at(
            workspace.path().join(SKILLS_PATH).as_path(),
            "ws-skill",
            "WS.",
        );
        let catalog = SkillCatalog::discover_all(workspace.path(), None, None).unwrap();
        assert_eq!(catalog.list().len(), 1);
        assert_eq!(catalog.list()[0].scope, SkillScope::Workspace);
    }

    #[test]
    fn scope_round_trips_through_wire_labels() {
        assert_eq!(SkillScope::Bundled.as_str(), "bundled");
        assert_eq!(SkillScope::User.as_str(), "user");
        assert_eq!(SkillScope::Workspace.as_str(), "workspace");
        assert_eq!(SkillScope::parse("user"), Some(SkillScope::User));
        assert_eq!(SkillScope::parse("bogus"), None);
        assert_eq!(SkillScope::default(), SkillScope::Workspace);
    }
}

/// Workspace-relative path of the Grug agent definitions root (the
/// `<name>/AGENT.md` convention, mirroring `<name>/SKILL.md`).
pub const AGENT_DEFS_PATH: &str = ".agents/agents";
/// The user-scope agents root (under the home directory).
pub const USER_AGENT_DEFS_PATH: &str = ".agents/agents";
const AGENT_DEF_FILE: &str = "AGENT.md";

/// Frontmatter summary of one Grug agent definition. `tools` is a per-type
/// allowlist (empty = the access-tier default surface); `model` optionally
/// pins the Small-Brain profile; `access` optionally PINS a maximum access
/// class — a `read_only` pin makes a `workspace_write` call a tool error
/// rather than a silent downgrade or an honored escalation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefSummary {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<AgentDefScope>,
}

/// Which root a definition was discovered in (the UI greys out shadowed
/// copies; the loader keeps the winner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentDefScope {
    User,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefDocument {
    pub summary: AgentDefSummary,
    /// The Markdown body — a system-prompt addendum for the child.
    pub instructions: String,
}

/// Discovery for Grug agent definitions across user and workspace scopes
/// (lowest → highest precedence; a workspace definition shadows a same-named
/// user one). Same walk discipline as [`SkillCatalog`]: dot-entries skipped,
/// names validated, `name` must match the directory, symlinked entries
/// rejected. Deliberately NOT a second discovery engine — it reuses this
/// crate's name validation, frontmatter splitting, hashing, and error
/// dialect; only the doc filename and frontmatter keys differ.
#[derive(Debug, Default)]
pub struct AgentDefsCatalog {
    packages: BTreeMap<String, (AgentDefSummary, std::path::PathBuf)>,
}

impl AgentDefsCatalog {
    /// Discover from the workspace root (`.agents/agents/`) and the user
    /// root (`~/.agents/agents/` supplied by the caller). Workspace shadows
    /// user per name. Missing roots are empty, not errors.
    pub fn discover(workspace: &Path, user_home: Option<&Path>) -> Result<Self> {
        let mut packages = BTreeMap::new();
        if let Some(home) = user_home {
            Self::discover_into(
                home.join(USER_AGENT_DEFS_PATH),
                AgentDefScope::User,
                &mut packages,
            )?;
        }
        Self::discover_into(
            workspace.join(AGENT_DEFS_PATH),
            AgentDefScope::Workspace,
            &mut packages,
        )?;
        Ok(Self { packages })
    }

    fn discover_into(
        root: PathBuf,
        scope: AgentDefScope,
        packages: &mut BTreeMap<String, (AgentDefSummary, std::path::PathBuf)>,
    ) -> Result<()> {
        if !root.exists() {
            return Ok(());
        }
        let resolved = root.canonicalize().unwrap_or_else(|_| root.clone());
        if !resolved.is_dir() {
            return Err(skill_error(format!(
                "{} must be a directory",
                resolved.display()
            )));
        }
        for entry in fs::read_dir(&resolved)? {
            let entry = entry?;
            let path = entry.path();
            let dir_name = entry.file_name();
            let dir_name = dir_name.to_str().ok_or_else(|| {
                skill_error(format!(
                    "agent definition directory name is not valid UTF-8: {}",
                    path.display()
                ))
            })?;
            if dir_name.starts_with('.') {
                continue;
            }
            validate_name(dir_name)?;
            if entry.file_type()?.is_symlink() || !entry.file_type()?.is_dir() {
                return Err(skill_error(format!(
                    "agent definition entries must be directories, not {}",
                    path.display()
                )));
            }
            let doc_path = path.join(AGENT_DEF_FILE);
            let (frontmatter, instructions) = read_skill_file(&doc_path)?;
            let summary = parse_agent_frontmatter(&frontmatter)?;
            if summary.name != dir_name {
                return Err(skill_error(format!(
                    "agent definition name '{}' must match directory '{}'",
                    summary.name, dir_name
                )));
            }
            if instructions.trim().is_empty() {
                return Err(skill_error(format!(
                    "agent definition '{}' must contain Markdown instructions (the                      system-prompt addendum for the child)",
                    summary.name
                )));
            }
            let mut summary = summary;
            summary.scope = Some(scope);
            // Workspace (higher scope) overwrites a same-named user copy.
            packages.insert(summary.name.clone(), (summary, path));
        }
        Ok(())
    }

    /// Sorted summaries of the active (highest-scope) definitions.
    pub fn list(&self) -> Vec<AgentDefSummary> {
        self.packages
            .values()
            .map(|(summary, _)| summary.clone())
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<AgentDefSummary> {
        self.packages.get(name).map(|(summary, _)| summary.clone())
    }

    /// Load one definition's full document (frontmatter + instructions).
    pub fn load(&self, name: &str) -> Result<AgentDefDocument> {
        let (summary, root) = self
            .packages
            .get(name)
            .ok_or_else(|| skill_error(format!("no agent definition named '{name}'")))?;
        let (_frontmatter, instructions) = read_skill_file(&root.join(AGENT_DEF_FILE))?;
        Ok(AgentDefDocument {
            summary: summary.clone(),
            instructions,
        })
    }
}

/// Parse `AGENT.md` frontmatter: `name` + `description` required; `tools`
/// (string array), `model`/`profile` (string — `model` wins when both
/// appear), and `access` (`read_only` | `workspace_write`) optional. Unknown
/// keys silently ignored (the skills permissiveness, so standard agent docs
/// drop in).
fn parse_agent_frontmatter(frontmatter: &str) -> Result<AgentDefSummary> {
    let documents = YamlLoader::load_from_str(frontmatter)
        .map_err(|error| skill_error(format!("invalid AGENT.md YAML: {error}")))?;
    if documents.len() != 1 {
        return Err(skill_error("AGENT.md must contain one YAML document"));
    }
    let mapping = documents[0]
        .as_hash()
        .ok_or_else(|| skill_error("AGENT.md frontmatter must be a mapping"))?;

    let name = required_string(mapping, "name")?;
    validate_name(&name)?;
    let description = required_string(mapping, "description")?;
    if description.trim().is_empty() || description.len() > MAX_DESCRIPTION_BYTES {
        return Err(skill_error(format!(
            "agent description must contain 1 to {MAX_DESCRIPTION_BYTES} bytes"
        )));
    }

    let mut tools = Vec::new();
    if let Some(value) = mapping.get(&Yaml::String("tools".to_string())) {
        tools = match value {
            Yaml::Null => Vec::new(),
            Yaml::Array(values) => values
                .iter()
                .map(|entry| {
                    entry
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| skill_error("agent 'tools' entries must be strings"))
                })
                .collect::<Result<Vec<_>>>()?,
            other => {
                return Err(skill_error(format!(
                    "agent 'tools' must be a list of strings, got {other:?}"
                )))
            }
        };
    }

    let model = mapping
        .get(&Yaml::String("model".to_string()))
        .or_else(|| mapping.get(&Yaml::String("profile".to_string())))
        .and_then(|value| value.as_str().map(str::to_string));

    let access = match mapping
        .get(&Yaml::String("access".to_string()))
        .and_then(|value| value.as_str())
    {
        None => None,
        Some(value @ ("read_only" | "workspace_write")) => Some(value.to_string()),
        Some(other) => {
            return Err(skill_error(format!(
                "agent 'access' must be 'read_only' or 'workspace_write', got '{other}'"
            )))
        }
    };

    Ok(AgentDefSummary {
        name,
        description,
        tools,
        model,
        access,
        scope: None,
    })
}

#[cfg(test)]
mod agent_defs_tests {
    use super::*;

    fn write_def(root: &Path, name: &str, frontmatter: &str, body: &str) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(AGENT_DEF_FILE),
            format!("---\n{frontmatter}\n---\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn discovers_workspace_definitions_and_loads_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        write_def(
            &workspace.join(AGENT_DEFS_PATH),
            "explore-fast",
            "name: explore-fast\ndescription: fast read-only scout\ntools:\n  - read\n  - grep\naccess: read_only",
            "Be fast. Report file paths.",
        );
        let catalog = AgentDefsCatalog::discover(workspace, None).unwrap();
        let list = catalog.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "explore-fast");
        assert_eq!(list[0].tools, vec!["read".to_string(), "grep".to_string()]);
        assert_eq!(list[0].access.as_deref(), Some("read_only"));
        let document = catalog.load("explore-fast").unwrap();
        assert!(document.instructions.contains("Be fast"));
    }

    #[test]
    fn workspace_shadows_user_per_name() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        let home = dir.path().join("home");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&home).unwrap();
        write_def(
            &home.join(USER_AGENT_DEFS_PATH),
            "scout",
            "name: scout\ndescription: user copy",
            "user body",
        );
        write_def(
            &workspace.join(AGENT_DEFS_PATH),
            "scout",
            "name: scout\ndescription: workspace copy",
            "workspace body",
        );
        let catalog = AgentDefsCatalog::discover(&workspace, Some(&home)).unwrap();
        let list = catalog.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].description, "workspace copy");
        assert_eq!(list[0].scope, Some(AgentDefScope::Workspace));
        assert!(catalog
            .load("scout")
            .unwrap()
            .instructions
            .contains("workspace body"));
    }

    #[test]
    fn rejects_bad_frontmatter_and_mismatched_names() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        // access value not in the pin vocabulary.
        write_def(
            &workspace.join(AGENT_DEFS_PATH),
            "bad-access",
            "name: bad-access\ndescription: x\naccess: loud",
            "body",
        );
        assert!(AgentDefsCatalog::discover(workspace, None).is_err());

        let dir2 = tempfile::tempdir().unwrap();
        write_def(
            &dir2.path().join(AGENT_DEFS_PATH),
            "other",
            "name: mismatch\ndescription: x",
            "body",
        );
        assert!(AgentDefsCatalog::discover(dir2.path(), None).is_err());

        // Unknown frontmatter keys are ignored (the skills permissiveness).
        let dir3 = tempfile::tempdir().unwrap();
        write_def(
            &dir3.path().join(AGENT_DEFS_PATH),
            "extra",
            "name: extra\ndescription: x\nmodel: flash\nunknown_key: fine",
            "body",
        );
        let catalog = AgentDefsCatalog::discover(dir3.path(), None).unwrap();
        assert_eq!(
            catalog.get("extra").unwrap().model.as_deref(),
            Some("flash")
        );
    }

    #[test]
    fn missing_roots_are_empty_not_errors() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = AgentDefsCatalog::discover(dir.path(), None).unwrap();
        assert!(catalog.list().is_empty());
    }

    #[test]
    fn a_malformed_skill_leaves_the_rest_of_the_catalog_standing() {
        // One broken file is its own state, not a gap in the listing: the
        // rest of the catalog stands, and the broken one is NAMED — the
        // message carries the skill's directory name ("invalid SKILL.md
        // YAML in 'broken-skill'"), because a bare byte offset leaves the
        // operator guessing which package to fix.
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join(".agents").join("skills");
        std::fs::create_dir_all(skills.join("broken-skill")).unwrap();
        std::fs::write(
            skills.join("broken-skill").join("SKILL.md"),
            "---\nname: broken-skill\ndescription: [unclosed\n---\nbody\n",
        )
        .unwrap();
        // A good package beside the broken one.
        let good = skills.join("good-skill");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("SKILL.md"),
            "---\nname: good-skill\ndescription: A good skill\n---\nbody\n",
        )
        .unwrap();
        let catalog = SkillCatalog::discover(dir.path()).unwrap();
        // The good skill stands.
        assert_eq!(catalog.list().len(), 1);
        assert_eq!(catalog.list()[0].name, "good-skill");
        assert!(catalog.load("good-skill").is_ok());
        // The broken one is named, with its reason.
        assert_eq!(catalog.broken_skills().len(), 1);
        let broken = &catalog.broken_skills()[0];
        assert_eq!(broken.name, "broken-skill");
        let message = broken.reason.clone();
        assert!(
            message.contains("invalid SKILL.md YAML in 'broken-skill'"),
            "{message}"
        );
        // And asking for it by name answers with the reason, not with
        // "unknown skill".
        let error = catalog.load("broken-skill").unwrap_err().to_string();
        assert!(error.contains("could not be loaded"), "{error}");
        assert!(error.contains("broken-skill"), "{error}");
        // Live read-back of the exact model-visible error (--nocapture).
        println!("SKILL YAML REJECTION: {error}");
    }

    #[test]
    fn bundled_skills_is_empty_by_policy() {
        // Bundled set is empty: code-review, git-hygiene, and
        // ios-simulator-loop live in the operator's dotfiles (user scope)
        // because a usage audit measured 1-4 loads in seven weeks, with zero
        // operator mentions. Shipping zero packages keeps the bundled scope
        // inert; re-bundling means updating this contract deliberately.
        assert!(
            BUNDLED_SKILLS.is_empty(),
            "re-bundled skills: update this test and the unbundle rationale"
        );
    }

    #[test]
    fn materialize_packages_writes_once_and_never_overwrites() {
        let sample = (
            "sample-skill",
            "Sample skill.",
            "---\nname: sample-skill\ndescription: Sample skill.\n---\n\nBody one.\n",
        );
        let dest = tempfile::tempdir().unwrap();
        materialize_packages(dest.path(), &[sample, sample]).unwrap();
        let file = dest.path().join("sample-skill").join(SKILL_FILE);
        assert!(fs::read_to_string(&file).unwrap().contains("Body one."));

        // An operator-edited materialized copy is never overwritten.
        fs::write(&file, "operator-edited").unwrap();
        materialize_packages(dest.path(), &[sample]).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "operator-edited");
    }

    #[test]
    fn materialize_packages_prunes_unlisted_package_directories() {
        let sample = (
            "sample-skill",
            "Sample skill.",
            "---\nname: sample-skill\n---\n\nBody.\n",
        );
        let dest = tempfile::tempdir().unwrap();
        materialize_packages(dest.path(), &[sample]).unwrap();
        let retired = dest.path().join("retired-skill");
        fs::create_dir_all(&retired).unwrap();
        fs::write(
            retired.join(SKILL_FILE),
            "---\nname: retired-skill\n---\n\nOld body.\n",
        )
        .unwrap();

        // An unlisted package directory is gone after materialize; a shipped
        // one stays.
        materialize_packages(dest.path(), &[sample]).unwrap();
        assert!(
            !retired.exists(),
            "stale bundled package survived materialize"
        );
        assert!(dest.path().join("sample-skill").join(SKILL_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn materialize_packages_leaves_symlinked_entries_alone() {
        // A symlink in the bundled root is operator wiring, not materialized
        // output: pruning must never reach through it.
        let dest = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("operator-skill");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join(SKILL_FILE), "operator").unwrap();
        std::os::unix::fs::symlink(&target, dest.path().join("operator-skill")).unwrap();

        materialize_packages(dest.path(), &[]).unwrap();
        assert!(target.join(SKILL_FILE).exists());
    }
}
