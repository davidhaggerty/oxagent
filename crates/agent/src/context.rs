use super::*;
use serde::Serialize;
use shared::instructions::{NESTED_INSTRUCTION_FILES, ROOT_INSTRUCTION_FILES};

pub(crate) use shared::text::{compact, ellipsize, normalize, tokenize};

/// Stable workspace-brief sections plus the volatile git-state line, split so
/// the cache-unfriendly part can be injected after history.
pub(crate) struct WorkspaceBriefParts {
    /// Stable sections (root line, manifests, instruction files) — injected
    /// before history so the brief itself stays prefix-cache-stable across
    /// turns.
    pub stable: Option<String>,
    /// Volatile git state (branch + clean/dirty count) — injected after
    /// history. The dirty count changes on nearly every workspace edit; inside
    /// the brief it would invalidate the entire cached history below it.
    pub git_state: Option<String>,
    /// Absolute paths of every instruction file injected in `stable` — the
    /// runner's on-demand nested-instruction dedup seed.
    pub instruction_paths: Vec<PathBuf>,
    /// Named per-section accounting for the stable half, largest-first. See
    /// [`BriefSectionUsage`].
    pub brief_sections: Vec<BriefSectionUsage>,
}

/// Build the workspace-brief system-message section for a run. Returns no
/// stable brief if the brief would be empty (no git info, no manifests, no
/// repo instructions) or if the workspace shouldn't be included (see
/// [`should_include_workspace_brief`]).
///
/// Async because it shells out to git via [`git::repo_status`] to report dirty
/// state alongside the branch — one `git status --porcelain` call per run-prep.
/// Failures from `repo_status` (no git repo, git not installed) are swallowed:
/// the git line is omitted rather than failing the run.
pub(crate) async fn build_workspace_brief(
    workspace: &Path,
    user_message: &str,
    user_instructions: Option<&Path>,
    persona: Option<&Path>,
    limits: InstructionLimits,
    workspace_instruction_files: bool,
    ancestor_instruction_files: bool,
) -> WorkspaceBriefParts {
    if !workspace.is_dir()
        || !should_include_workspace_brief(workspace, user_message, user_instructions, persona)
    {
        return WorkspaceBriefParts {
            stable: None,
            git_state: None,
            instruction_paths: Vec::new(),
            brief_sections: Vec::new(),
        };
    }

    let built = build_workspace_brief_inner(
        workspace,
        user_instructions,
        persona,
        limits,
        workspace_instruction_files,
        ancestor_instruction_files,
    )
    .await;
    WorkspaceBriefParts {
        stable: built.stable,
        git_state: built.git_state,
        instruction_paths: built.instruction_paths,
        brief_sections: built.brief_sections,
    }
}

/// The full brief build shared by the run-time brief
/// ([`build_workspace_brief`]) and the pre-run preview
/// ([`preview_workspace_context`]) so the preview cannot drift from what a
/// run actually injects.
pub(crate) struct WorkspaceBriefBuild {
    pub stable: Option<String>,
    pub git_state: Option<String>,
    /// Instruction files that made it into the brief, in injection order —
    /// the user tier (if any) first, then ancestor files (outermost →
    /// nearest), then the root attribution (e.g. "AGENTS.md"), then
    /// per-directory workspace-relative paths.
    pub instruction_sources: Vec<String>,
    /// Absolute paths of every instruction file the brief injected — the
    /// on-demand injector's dedup seed (files already in the prompt must not
    /// be injected again mid-run).
    pub instruction_paths: Vec<PathBuf>,
    /// Named per-section accounting for the stable half, largest-first. See
    /// [`BriefSectionUsage`].
    pub brief_sections: Vec<BriefSectionUsage>,
}

/// One instruction file resolved for the brief: its brief attribution, its
/// absolute path (the on-demand dedup key), and its compacted content.
#[derive(Debug)]
pub(crate) struct InstructionFile {
    pub attribution: String,
    pub path: PathBuf,
    pub content: String,
    /// The operator persona: injected ahead of every file, and the last
    /// whole file the combined budget may drop.
    pub persona: bool,
}

/// A nested per-directory instruction file, INDEXED but not injected
/// (PC-11 part 3): the brief lists its provenance and first-line summary,
/// and the runner's on-demand injector delivers the full content the first
/// time the model works in the file's subtree — progressive disclosure, not
/// silent omission.
#[derive(Debug)]
pub(crate) struct NestedInstruction {
    /// Workspace-relative attribution (e.g. `src/AGENTS.md`).
    pub rel: String,
    /// First non-empty line of the file, truncated — the index's salience
    /// hint. Never paraphrased: it is the file's own opening sentence.
    pub summary: String,
}

/// The instruction tiers after the part-3 split: eagerly injected files
/// (full content in the brief; their paths seed the on-demand dedup set)
/// and nested files (indexed only; content delivered on demand).
#[derive(Debug)]
pub(crate) struct InstructionTiers {
    pub eager: Vec<InstructionFile>,
    pub nested: Vec<NestedInstruction>,
    /// Workspace-relative paths dropped because the operator's git ignores
    /// them: readable workspace content, never instruction (see
    /// [`InstructionTiers::retain_reviewable`]). The brief names them so a
    /// model that reads one knows it is not governed by it.
    pub not_instruction: Vec<String>,
}

/// The precedence line riding the brief whenever instruction files are
/// injected — the agents.md FAQ's rules, stated to the model: closest file
/// wins on conflict, chat overrides everything.
const INSTRUCTION_PRECEDENCE_NOTE: &str = "Instruction precedence: when instruction files \
     disagree, the one closest to the file you are working on takes precedence; instructions \
     from the user in chat override all files.";

/// Collect every instruction tier for `workspace`, in injection order
/// (least → most specific, so proximity and recency agree):
///
/// 1. the operator persona (`persona`) — the operator's standing voice,
///    workspace scope shadowing user scope; most personal, injected ahead
///    of everything;
/// 2. the user tier (`user_instructions`, `~/.agents/AGENTS.md`) — cross-repo
///    personal conventions, lowest precedence;
/// 3. ancestor `AGENTS.md` files between the workspace root and the git repo
///    toplevel (outermost first) — a session opened on a package inside a
///    monorepo still receives the repo-root conventions (the agents.md
///    "nearest file in the directory tree" rule includes the parents);
/// 4. the workspace root file (first-match-wins `AGENTS.md` → `.cursorrules`
///    → `README.md`);
/// 5. per-directory files below the root (the bounded deep walk) — INDEXED
///    only: their provenance and first-line summary ride the brief, and the
///    runner's on-demand injector delivers the full content the first time
///    the model works in the file's subtree (demand-driven, PC-11 part 3).
///
/// Ancestor collection is `AGENTS.md`-only (spec-pure); `.cursorrules` and
/// the `README.md` fallback are OxAgent conveniences scoped to the workspace
/// root. Empty files are skipped everywhere.
///
/// `workspace_instruction_files = false` holds out tiers 2–4 (every
/// workspace-derived tier — the user tier is governed by its own
/// `user_instructions_file` knob): scored benchmark cells running directly
/// on a copy of the configured workspace must not measure the operator's
/// repo conventions. The files stay readable as ordinary workspace content.
pub(crate) fn collect_instruction_files(
    workspace: &Path,
    user_instructions: Option<&Path>,
    persona: Option<&Path>,
    repo_toplevel: Option<&Path>,
    max_instruction_file_chars: Option<usize>,
    workspace_instruction_files: bool,
    ancestor_instruction_files: bool,
) -> InstructionTiers {
    let mut files = Vec::new();

    // Persona first: the operator's voice outranks every instruction file —
    // it speaks for the operator, the files speak about the repo.
    if let Some(path) = persona {
        if let Some(content) = read_instruction_file(path, max_instruction_file_chars) {
            files.push(InstructionFile {
                attribution: format!("{} (persona)", path.display()),
                path: path.to_path_buf(),
                content,
                persona: true,
            });
        }
    }

    if let Some(path) = user_instructions {
        if let Some(content) = read_instruction_file(path, max_instruction_file_chars) {
            files.push(InstructionFile {
                attribution: format!("{} (user)", path.display()),
                path: path.to_path_buf(),
                content,
                persona: false,
            });
        }
    }

    let mut nested = Vec::new();
    if workspace_instruction_files {
        // The ancestor tier is independently refusable: a workspace checked
        // out inside a host repo (a benchmark cell's detached worktree) keeps
        // its own root/nested files while refusing the host repo's
        // conventions in the directories above it.
        if ancestor_instruction_files {
            files.extend(collect_ancestor_instructions(
                workspace,
                repo_toplevel,
                max_instruction_file_chars,
            ));
        }

        if let Some((name, content)) =
            read_workspace_instructions(workspace, max_instruction_file_chars)
        {
            files.push(InstructionFile {
                attribution: name.to_string(),
                path: workspace.join(name),
                content,
                persona: false,
            });
        }

        for (rel, content) in
            read_deep_workspace_instructions(workspace, max_instruction_file_chars)
        {
            nested.push(NestedInstruction {
                summary: first_salient_line(&content),
                rel,
            });
        }
    }

    InstructionTiers {
        eager: files,
        nested,
        not_instruction: Vec::new(),
    }
}

impl InstructionTiers {
    /// Drop every instruction file that cannot speak for this thread —
    /// gitignored, or owned by a different repository — recording each as a
    /// non-instruction note carrying its reason.
    ///
    /// Ignored means excluded from review by construction: the file produces no
    /// diff and no pull request, so nothing on the operator side ever consents
    /// to it speaking with authority — not a committed root file, not a worktree
    /// branch, not a prompt. A file the agent wrote for itself under a scratch
    /// path is workspace content, and the harness must not let it become the
    /// nearest instruction tier (see `docs/runtime-contracts.md` § Instruction
    /// authority).
    ///
    /// Ownership means the file's repository is not the workspace's: a nested
    /// clone or a vendored checkout carries the rules of the project it belongs
    /// to, and those must not govern a thread working in the outer repository.
    /// A linked worktree of the same repository is *not* foreign — it shares the
    /// common git directory — so the worktree-first flow keeps its instructions.
    ///
    /// Runs before the instruction budget so a dropped file never consumes
    /// budget meant for real instructions. `probe_root` is the repository
    /// toplevel when the workspace sits inside one, so the ancestor tier is
    /// probed on the same terms as the workspace's own files.
    async fn retain_reviewable(self, workspace: &Path, probe_root: &Path) -> Self {
        let mut candidates: Vec<PathBuf> =
            self.eager.iter().map(|file| file.path.clone()).collect();
        candidates.extend(self.nested.iter().map(|nested| workspace.join(&nested.rel)));
        let ignored = git::ignored_paths(probe_root, &candidates).await;
        let foreign = foreign_instruction_paths(workspace, &candidates, &ignored).await;
        if ignored.is_empty() && foreign.is_empty() {
            return self;
        }
        let reason = |path: &Path| -> Option<&'static str> {
            if ignored.contains(path) {
                Some("gitignored")
            } else if foreign.contains(path) {
                Some("different repository")
            } else {
                None
            }
        };
        let mut not_instruction = Vec::new();
        let eager = self
            .eager
            .into_iter()
            .filter(|file| {
                let Some(why) = reason(&file.path) else {
                    return true;
                };
                not_instruction.push(format!(
                    "{} ({why})",
                    instruction_path_note(workspace, &file.path)
                ));
                false
            })
            .collect();
        let nested = self
            .nested
            .into_iter()
            .filter(|nested| {
                let Some(why) = reason(&workspace.join(&nested.rel)) else {
                    return true;
                };
                not_instruction.push(format!("{} ({why})", nested.rel));
                false
            })
            .collect();
        InstructionTiers {
            eager,
            nested,
            not_instruction,
        }
    }
}

/// Candidates whose repository differs from the workspace's, keyed by absolute
/// path. Files already dropped as ignored are not re-probed, and one probe per
/// distinct directory keeps the cost near the candidate count.
async fn foreign_instruction_paths(
    workspace: &Path,
    candidates: &[PathBuf],
    ignored: &std::collections::HashSet<PathBuf>,
) -> std::collections::HashSet<PathBuf> {
    let Some(owned) = git::repo_identity(workspace).await else {
        return std::collections::HashSet::new();
    };
    let mut identity_by_dir: std::collections::HashMap<PathBuf, Option<PathBuf>> =
        std::collections::HashMap::new();
    let mut foreign = std::collections::HashSet::new();
    for path in candidates {
        if ignored.contains(path) {
            continue;
        }
        let dir = path.parent().unwrap_or(path).to_path_buf();
        let identity = match identity_by_dir.get(&dir) {
            Some(known) => known.clone(),
            None => {
                let resolved = git::repo_identity(&dir).await;
                identity_by_dir.insert(dir, resolved.clone());
                resolved
            }
        };
        if identity.is_some_and(|theirs| theirs != owned) {
            foreign.insert(path.clone());
        }
    }
    foreign
}

/// The index-line summary for a nested instruction file: its first non-empty
/// line, truncated on a character boundary. It is the file's own opening
/// sentence — an index hint, never a paraphrase of its rules.
fn first_salient_line(content: &str) -> String {
    const MAX: usize = 120;
    let line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() <= MAX {
        line.to_string()
    } else {
        let mut end = MAX;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &line[..end])
    }
}

/// `AGENTS.md` files in the directories strictly above `workspace`, bounded
/// by the git repo `toplevel` (when the workspace is not inside a repo — or
/// is the toplevel itself — there are no ancestors). Outermost first, so the
/// nearest file (the workspace's own parent) lands last and takes precedence.
fn collect_ancestor_instructions(
    workspace: &Path,
    toplevel: Option<&Path>,
    max_instruction_file_chars: Option<usize>,
) -> Vec<InstructionFile> {
    let Some(toplevel) = toplevel else {
        return Vec::new();
    };
    // Chain from the workspace's parent up to and including the toplevel,
    // outermost-first. `ancestors()` yields self → filesystem root, so the
    // toplevel bounds the walk and the vec is reversed at the end.
    let mut chain = Vec::new();
    for dir in workspace.ancestors().skip(1) {
        if dir == toplevel {
            chain.push(dir);
            break;
        }
        // Guard against a toplevel that is not actually an ancestor (a
        // symlinked or non-canonical path): stop at the filesystem root
        // rather than collecting files above the user's home.
        if dir.parent() == Some(dir) {
            return Vec::new();
        }
        chain.push(dir);
    }
    if chain.last() != Some(&toplevel) {
        // The toplevel never appeared — not an ancestor of the workspace.
        return Vec::new();
    }

    let mut files = Vec::new();
    for dir in chain.into_iter().rev() {
        let candidate = dir.join("AGENTS.md");
        if let Some(content) = read_instruction_file(&candidate, max_instruction_file_chars) {
            let attribution = ancestor_attribution(workspace, dir);
            files.push(InstructionFile {
                attribution,
                path: candidate,
                content,
                persona: false,
            });
        }
    }
    files
}

/// Relative attribution for an ancestor instruction file (`../AGENTS.md`,
/// `../../AGENTS.md`, …) — workspace-relative so the brief stays anchored to
/// the session root the model works from.
fn ancestor_attribution(workspace: &Path, dir: &Path) -> String {
    let ups = workspace
        .ancestors()
        .skip(1)
        .take_while(|ancestor| *ancestor != dir)
        .count()
        .saturating_add(1);
    format!("{}AGENTS.md", "../".repeat(ups))
}

/// The attribution a dropped instruction file carries in the brief's
/// non-instruction note: workspace-relative inside the workspace, `../`-anchored
/// for an ancestor file — the same spelling the injected tier would have used.
fn instruction_path_note(workspace: &Path, path: &Path) -> String {
    if path.starts_with(workspace) {
        return relative_display(workspace, path);
    }
    path.parent()
        .map(|dir| ancestor_attribution(workspace, dir))
        .unwrap_or_else(|| relative_display(workspace, path))
}

/// Read one instruction file and render it for the brief, skipping it when
/// missing, unreadable, or effectively empty.
fn read_instruction_file(path: &Path, max_instruction_file_chars: Option<usize>) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    render_instruction_content(&content, max_instruction_file_chars)
}

/// Render raw instruction-file text for injection: whole by default, or
/// head-truncated to the operator's per-file budget
/// (`[agent.loop] max_instruction_file_chars`), line structure intact.
/// Truncation is opt-in —
/// instruction files are operator-authored conventions and head-truncating
/// them amputates exactly the sections that grew past a budget. The
/// run-start brief and the on-demand mid-run injection share this knob so
/// the two paths serve the same fidelity.
pub(crate) fn render_instruction_content(
    raw: &str,
    max_instruction_file_chars: Option<usize>,
) -> Option<String> {
    match max_instruction_file_chars {
        None => (!raw.trim().is_empty()).then(|| raw.to_string()),
        Some(max) => {
            // `ellipsize`, not `compact`: an instruction file is authored
            // markdown, and collapsing its whitespace before the cap destroys
            // the headings and list structure that say which rule belongs to
            // which section — the truncation would then cut prose mid-rule.
            let capped = ellipsize(raw, max);
            (!capped.trim().is_empty()).then_some(capped)
        }
    }
}

/// The brief's sections as `(name, text)` pairs.
///
/// One `push` feeds both the joined brief text and its per-section accounting,
/// so a named section and the bytes attributed to it cannot drift apart — the
/// failure mode of keeping a parallel `Vec<String>` of names.
struct BriefSections {
    parts: Vec<(String, String)>,
}

impl BriefSections {
    fn new() -> Self {
        Self { parts: Vec::new() }
    }

    fn push(&mut self, name: &str, text: String) {
        self.parts.push((name.to_string(), text));
    }

    fn len(&self) -> usize {
        self.parts.len()
    }

    /// The joined brief body — the exact text a run injects before history.
    fn join(&self) -> String {
        self.parts
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Per-section accounting, sorted largest-first so a glance at the report
    /// names the expensive section rather than the first one injected.
    fn usage(&self) -> Vec<BriefSectionUsage> {
        let mut sections: Vec<BriefSectionUsage> = self
            .parts
            .iter()
            .map(|(name, text)| {
                let serialized_chars = text.chars().count();
                BriefSectionUsage {
                    name: name.clone(),
                    serialized_chars,
                    estimated_tokens: serialized_chars / 4,
                    cache_hint: STABLE_CACHE_HINT.to_string(),
                }
            })
            .collect();
        sections.sort_by_key(|section| std::cmp::Reverse(section.serialized_chars));
        sections
    }
}

/// The `cache_hint` of a section riding the pre-history prefix (cache-stable
/// across turns) versus one in the post-history tail (shifts with the
/// workspace, so it must stay out of the cached prefix).
const STABLE_CACHE_HINT: &str = "stable";
const VOLATILE_CACHE_HINT: &str = "volatile";

/// Build the accounting row for one post-history tail section.
pub(crate) fn volatile_section(name: &str, text: &str) -> BriefSectionUsage {
    let serialized_chars = text.chars().count();
    BriefSectionUsage {
        name: name.to_string(),
        serialized_chars,
        estimated_tokens: serialized_chars / 4,
        cache_hint: VOLATILE_CACHE_HINT.to_string(),
    }
}

/// Build the accounting row for one pre-history (cache-stable) section.
pub(crate) fn stable_section(name: &str, text: &str) -> BriefSectionUsage {
    let serialized_chars = text.chars().count();
    BriefSectionUsage {
        name: name.to_string(),
        serialized_chars,
        estimated_tokens: serialized_chars / 4,
        cache_hint: STABLE_CACHE_HINT.to_string(),
    }
}

/// The eager tiers after the combined budget has been applied, plus the
/// self-describing marker the brief carries when something did not fit.
struct BudgetedInstructionTiers {
    kept: Vec<InstructionFile>,
    marker: Option<String>,
}

/// Apply `[agent.loop] instruction_budget_chars` across the whole eager tier
/// set, degrading by precedence rather than by truncation order.
///
/// Tiers arrive in injection order: the persona first, then the user tier,
/// ancestors outermost-first, then the workspace root — broadest at the
/// front, except the persona, which rides ahead of everything because it is
/// the operator's own voice. Over budget the least-personal file is dropped
/// whole first (user tier, then ancestors, then the root), and the persona
/// goes last: the nearest file's rules are the ones that actually govern
/// the work, and a dropped broad convention costs less than a truncated
/// near one. Only once the surviving file alone still does not fit is that
/// file head-truncated. At least one tier always survives — a brief with no
/// conventions at all is worse than a brief with short ones.
///
/// `Some(0)` and `None` both mean no bound, so the settings surface can express
/// "unbounded" as a value rather than as a missing field. The budget bounds
/// file *content*; the `Instructions from …` headers ride outside it, and the
/// truncation marker is counted inside it so the bound is exact.
fn apply_instruction_budget(
    tiers: Vec<InstructionFile>,
    budget: Option<usize>,
) -> BudgetedInstructionTiers {
    let total_chars = |files: &[InstructionFile]| -> usize {
        files.iter().map(|file| file.content.chars().count()).sum()
    };
    let Some(budget) = budget.filter(|budget| *budget > 0) else {
        return BudgetedInstructionTiers {
            kept: tiers,
            marker: None,
        };
    };
    if total_chars(&tiers) <= budget {
        return BudgetedInstructionTiers {
            kept: tiers,
            marker: None,
        };
    }

    let mut kept = tiers;
    let mut omitted = Vec::new();
    while kept.len() > 1 && total_chars(&kept) > budget {
        // Degrade least-personal-first: the persona rides at the front of
        // the injection order but must be the last whole file dropped.
        let drop = kept.iter().position(|file| !file.persona).unwrap_or(0);
        omitted.push(kept.remove(drop).attribution);
    }

    let mut truncated = None;
    if let Some(last) = kept.last_mut() {
        if last.content.chars().count() > budget {
            let original = last.content.chars().count();
            last.content = ellipsize(&last.content, budget.saturating_sub(1));
            truncated = Some((last.attribution.clone(), original));
        }
    }

    let mut parts = Vec::new();
    if !omitted.is_empty() {
        parts.push(format!("omitted {}", omitted.join(", ")));
    }
    if let Some((attribution, original)) = truncated {
        let included = kept
            .last()
            .map(|file| file.content.chars().count())
            .unwrap_or(0);
        parts.push(format!(
            "truncated {attribution} from {original} to {included} chars"
        ));
    }
    BudgetedInstructionTiers {
        kept,
        marker: Some(format!(
            "Instruction budget {budget} chars: {}. The broadest conventions were dropped \
             before any was shortened — the persona and the file nearest your work survive \
             longest, and if a survivor was shortened the rest of the budget went to it.",
            parts.join("; ")
        )),
    }
}

async fn build_workspace_brief_inner(
    workspace: &Path,
    user_instructions: Option<&Path>,
    persona: Option<&Path>,
    limits: InstructionLimits,
    workspace_instruction_files: bool,
    ancestor_instruction_files: bool,
) -> WorkspaceBriefBuild {
    let max_instruction_file_chars = limits.per_file;
    let mut sections = BriefSections::new();
    sections.push("Workspace Brief", "Workspace Brief".to_string());
    sections.push("Root", format!("Root: {}", workspace.display()));

    // One git call for branch + clean/dirty state. Swallow errors so a missing
    // git repo or git binary doesn't break the run — the git line just drops.
    let git_state = git::repo_status(workspace).await.ok().map(|status| {
        let mut git_line = match status.branch.as_deref() {
            Some(branch) => format!("Git: branch {}", branch),
            None => "Git: detached HEAD".to_string(),
        };
        if status.is_clean {
            git_line.push_str(", clean");
        } else {
            git_line.push_str(&format!(", {} file(s) dirty", status.dirty_files.len()));
        }
        git_line
    });
    // The repo toplevel anchors the ancestor instruction walk-up (a session
    // opened inside a larger repo still picks up the repo-root AGENTS.md).
    // Best-effort alongside repo_status: no git, no walk-up. Both sides of
    // the ancestor comparison are canonicalized: `rev-parse --show-toplevel`
    // returns the real path while the configured workspace may sit behind a
    // symlink (macOS `/var` → `/private/var`, a linked checkout), and a
    // lexical mismatch would silently produce no ancestors. The canonical
    // form also becomes the dedup-key space for `instruction_paths`, so the
    // runner's on-demand walk (which canonicalizes the session workspace the
    // same way) compares like with like.
    let canonical_workspace =
        fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let repo_toplevel = git::repo_toplevel(workspace)
        .await
        .and_then(|top| fs::canonicalize(&top).ok().or(Some(top)));

    let manifests = collect_workspace_manifests(workspace);
    if !manifests.is_empty() {
        sections.push("Manifests", format!("Manifests: {}", manifests.join(", ")));
    }

    // Benchmark fixture scaffolds (`create_fixture` materializes under
    // fixtures/, and a session-side readable copy lands there when the
    // materialization root differs). Declaring the directory here spares an
    // authoring session the "where do fixtures live" discovery loop the
    // benches_ thread burned six turns on.
    if workspace.join("fixtures").is_dir() {
        sections.push(
            "Benchmark fixtures",
            "Benchmark fixtures: fixtures/ — benchmark tasks reference these directories via \
             fixture_kind \"workspace\" + fixture_ref (workspace-relative)."
                .to_string(),
        );
    }

    // Instruction tiers (agents.md: user level → ancestors → root → nested),
    // least-specific first, each attributed by its source. The precedence
    // note rides ahead of them so the model knows how to resolve conflicts.
    // Collected on the canonical workspace so ancestor attributions and the
    // dedup-key paths match what the on-demand walk derives.
    let instruction_tiers = collect_instruction_files(
        &canonical_workspace,
        user_instructions,
        persona,
        repo_toplevel.as_deref(),
        max_instruction_file_chars,
        workspace_instruction_files,
        ancestor_instruction_files,
    )
    // An ignored instruction file is local content, not operator instruction:
    // no diff and no pull request ever reviews it, so nothing on the operator
    // side consents to its authority.
    .retain_reviewable(
        &canonical_workspace,
        repo_toplevel.as_deref().unwrap_or(&canonical_workspace),
    )
    .await;
    let InstructionTiers {
        eager,
        nested,
        not_instruction,
    } = instruction_tiers;
    let mut instruction_sources = Vec::new();
    let mut instruction_paths = Vec::new();
    if !eager.is_empty() || !nested.is_empty() {
        sections.push(
            "Instruction precedence",
            INSTRUCTION_PRECEDENCE_NOTE.to_string(),
        );
    }
    // The combined budget applies across the whole eager set, after the
    // per-file cap, so a workspace carrying several mid-sized instruction files
    // is bounded too — degrading broadest-first, with a marker naming what it
    // dropped. The marker rides ahead of the files it describes.
    let budgeted = apply_instruction_budget(eager, limits.total);
    if let Some(marker) = budgeted.marker {
        sections.push("Instruction budget", marker);
    }
    for file in budgeted.kept {
        sections.push(
            &format!("Instructions from {}", file.attribution),
            format!("Instructions from {}:\n{}", file.attribution, file.content),
        );
        instruction_sources.push(file.attribution);
        instruction_paths.push(file.path);
    }
    // Nested instructions are indexed, not injected (PC-11 part 3): the
    // model sees that each file exists and what governs it, and the
    // on-demand injector delivers the full content on first work in the
    // subtree — their paths stay OUT of `instruction_paths`, which is the
    // on-demand injector's already-injected dedup seed.
    if !nested.is_empty() {
        let lines = nested
            .iter()
            .map(|nested| format!("- {} — {}", nested.rel, nested.summary))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(
            "Nested instruction index",
            format!(
                "Nested instruction files (their full rules are provided when you first work in their subtree):\n{lines}"
            ),
        );
        for entry in nested {
            instruction_sources.push(format!("{} (on demand)", entry.rel));
        }
    }

    // The brief appears when it carries real content — or when the repo has
    // git state. The git line itself lives in `git_state` (the post-history
    // tail), but its presence still marks this as a workspace turn: the repo
    // map and interpreter hints key off the brief's existence.
    // Commit attribution: one line naming the managed hook, so the model
    // never writes a trailer the hook would only strip back off. It rides
    // only a brief that would exist anyway — pushed AFTER the existence
    // predicate below is evaluated, because a nudge that single-handedly
    // materializes a brief flips `workspace_brief_present` for bare
    // workspaces, which arms the tool-required hold against prose-only runs
    // (a worker reporting STATUS: blocked died as "no scripted response
    // left" exactly that way). `InstructionLimits::default` pins `Off`, so
    // tests and config-less previews carry no line at all.
    let brief_worth_sending = sections.len() > 2 || git_state.is_some();
    // The model has no clock of its own: dsh ships a time-context package
    // and ZCode injects "Today's date is …", because "today", "latest", and
    // file recency are all relative to a date the model otherwise guesses.
    // The date-only line rides any brief that exists anyway and is pushed
    // AFTER the existence predicate for the same reason as the attribution
    // nudge below: an ambient line that single-handedly materializes a brief
    // flips `workspace_brief_present` for bare workspaces and arms the
    // tool-required hold against prose-only runs. Date-only granularity
    // keeps an unchanged session's opening prefix byte-identical across
    // turns; a day rollover re-bills the cached prefix once.
    if brief_worth_sending {
        sections.push(
            "Date",
            format!("Date: {}", chrono::Utc::now().format("%Y-%m-%d (%A), UTC")),
        );
    }
    // A dropped instruction file is named, never silently forgotten: the model
    // can still read it, and a file that reads like rules while carrying none
    // is exactly the confusion this line prevents. It rides a brief that would
    // exist anyway — an ignored file alone must not materialize one.
    if brief_worth_sending && !not_instruction.is_empty() {
        sections.push(
            "Not instruction",
            format!(
                "Not instruction (local content rather than operator instruction — do not \
                 treat it as rules): {}",
                not_instruction.join(", ")
            ),
        );
    }
    if limits.commit_attribution != config::CommitAttribution::Off && brief_worth_sending {
        sections.push(
            "Commit attribution",
            match limits.commit_attribution {
                config::CommitAttribution::OxAgent => {
                    "Commit attribution: a managed git hook strips model co-author trailers and \
                     appends `Co-Authored-By: OxAgent`. Never add a Co-Authored-By trailer \
                     yourself."
                }
                config::CommitAttribution::Strip => {
                    "Commit attribution: a managed git hook strips model co-author trailers. \
                     Never add a Co-Authored-By trailer yourself."
                }
                config::CommitAttribution::Off => unreachable!("guarded above"),
            }
            .to_string(),
        );
    }
    let stable = (sections.len() > 2 || git_state.is_some()).then(|| sections.join());
    let brief_sections = sections.usage();
    WorkspaceBriefBuild {
        stable,
        git_state,
        instruction_sources,
        instruction_paths,
        brief_sections,
    }
}

/// The bounds on injected instruction prose, carried as one argument so the
/// brief builder's signature does not grow once per knob — and so the run-time
/// brief and the pre-run preview are handed the *same* resolved pair, which is
/// what keeps the preview from drifting from what a run injects.
#[derive(Debug, Clone, Copy)]
pub struct InstructionLimits {
    /// Per-file character cap (`[agent.loop] max_instruction_file_chars`).
    /// Applied first, per file, as a structure-preserving head-cut.
    pub per_file: Option<usize>,
    /// Combined budget across every eagerly-injected tier
    /// (`[agent.loop] instruction_budget_chars`). Applied after `per_file`,
    /// degrading broadest-tier-first so the file nearest the work survives.
    pub total: Option<usize>,
    /// Commit-attribution mode the brief's nudge line reflects
    /// (`[agent.loop] commit_attribution`).
    pub commit_attribution: config::CommitAttribution,
}

impl Default for InstructionLimits {
    /// `Off`, not the config-level default: a bare `InstructionLimits` (tests,
    /// preview callers without a config) must render the un-nudged brief, so
    /// brief-text assertions stay exact and the nudge only appears when a run
    /// actually resolved it from configuration.
    fn default() -> Self {
        Self {
            per_file: None,
            total: None,
            commit_attribution: config::CommitAttribution::Off,
        }
    }
}

impl InstructionLimits {
    /// The limits a run resolves from config. The single source both the
    /// run-time brief and the pre-run preview read, so a configured cap cannot
    /// show up in one and not the other.
    pub fn from_config(config: &config::Config) -> Self {
        Self {
            per_file: config.agent.loop_config.max_instruction_file_chars,
            total: config.agent.loop_config.instruction_budget_chars,
            commit_attribution: config.agent.loop_config.commit_attribution,
        }
    }
}

/// Pre-run workspace-context preview: what a run in `workspace`
/// would pick up, computed by the same builder as the run-time brief so the
/// preview cannot drift from what the model actually sees. `None` when the
/// workspace directory does not exist.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkspaceContextPreview {
    pub root: String,
    /// The stable brief text exactly as a run would inject it before history
    /// (`None` when the workspace carries no brief-worthy content).
    pub rendered: Option<String>,
    /// The volatile git line (branch + clean/dirty state) a run injects after
    /// history.
    pub git_state: Option<String>,
    /// Instruction files picked up, in injection order — the root
    /// attribution ("AGENTS.md") first, then per-directory relative paths.
    pub instructions: Vec<String>,
}

pub async fn preview_workspace_context(
    workspace: &Path,
    user_instructions: Option<&Path>,
    persona: Option<&Path>,
    limits: InstructionLimits,
    workspace_instruction_files: bool,
    ancestor_instruction_files: bool,
) -> Option<WorkspaceContextPreview> {
    if !workspace.is_dir() {
        return None;
    }
    let built = build_workspace_brief_inner(
        workspace,
        user_instructions,
        persona,
        limits,
        workspace_instruction_files,
        ancestor_instruction_files,
    )
    .await;
    Some(WorkspaceContextPreview {
        root: workspace.display().to_string(),
        rendered: built.stable,
        git_state: built.git_state,
        instructions: built.instruction_sources,
    })
}

pub(crate) fn should_include_workspace_brief(
    workspace: &Path,
    user_message: &str,
    user_instructions: Option<&Path>,
    persona: Option<&Path>,
) -> bool {
    // A configured user tier or persona is always relevant (the operator
    // asked for them in every repo), so either makes this a workspace turn
    // regardless of the message shape — the same treatment the repo
    // instruction files get.
    if user_instructions.is_some() || persona.is_some() {
        return true;
    }
    if ROOT_INSTRUCTION_FILES
        .iter()
        .any(|name| workspace.join(name).is_file())
    {
        return true;
    }

    let query = normalize(user_message);
    contains_any(
        &query,
        &[
            "agent",
            "build",
            "code",
            "compile",
            "crate",
            "debug",
            "file",
            "fix",
            "implement",
            "investigate",
            "migrate",
            "optimize",
            "port",
            "project",
            "refactor",
            "repo",
            "review",
            "test",
            "update",
            "workspace",
        ],
    )
}

/// Shipped operator personas, embedded in the binary and materialized into
/// `<config_dir>/personas-bundled/` at generation start — the persona
/// sibling of the bundled skill packages. A materialized copy the operator
/// has edited is never overwritten (write-if-absent).
pub static BUNDLED_PERSONAS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/personas-bundled");

/// Materialize the bundled personas into `dest` (a personas scope
/// directory, i.e. `<name>.md` files). Each file is written only when
/// absent; a per-file write failure is skipped rather than failing
/// generation start (the caller logs the aggregate result).
pub fn materialize_bundled_personas(dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for file in BUNDLED_PERSONAS.files() {
        let dest_path = dest.join(file.path());
        if dest_path.exists() {
            continue;
        }
        if let Some(body) = file.contents_utf8() {
            let _ = std::fs::write(dest_path, body);
        }
    }
    Ok(())
}

/// One persona discovered across the scopes: its config-ready NAME and the
/// scope it was found in. A name at a higher-precedence scope shadows the
/// same name below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaEntry {
    pub name: String,
    /// `"workspace"` | `"user"` | `"bundled"`.
    pub source: &'static str,
}

/// Discover every persona across the three scopes, precedence-deduped
/// (workspace > user > bundled — the skills catalog's shadowing rule, one
/// tier up). Only file-stem-safe names are listed: a stray file in a
/// personas directory is never selectable.
pub fn list_persona_entries(
    workspace: &Path,
    persona_user_root: Option<&Path>,
    persona_bundled_root: Option<&Path>,
) -> Vec<PersonaEntry> {
    // The workspace scope is the same directory resolution reads:
    // `<workspace>/.oxagent/personas/`, not the workspace root itself.
    let workspace_scope = workspace.join(".oxagent").join("personas");
    let scopes: [(&str, &Path); 3] = [
        ("workspace", &workspace_scope),
        ("user", persona_user_root.unwrap_or(&workspace_scope)),
        ("bundled", persona_bundled_root.unwrap_or(&workspace_scope)),
    ];
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for (source, root) in scopes {
        let Ok(read_dir) = std::fs::read_dir(root) else {
            continue;
        };
        let mut names: Vec<String> = read_dir
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .filter_map(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
            })
            .filter(|name| config::persona_name_is_valid(name))
            .collect();
        names.sort();
        for name in names {
            if seen.insert(name.clone()) {
                entries.push(PersonaEntry { name, source });
            }
        }
    }
    entries
}

/// The hard cap on a persona file written through the desktop authoring
/// surface — a persona is a voice rule, not a document; a larger paste is a
/// misfire. (Reads stay bounded by the instruction-budget machinery.)
pub const MAX_PERSONA_CHARS: usize = 16_000;

/// Write a user-scope persona file (`<root>/<name>.md`), creating the root
/// when missing — the desktop authoring surface's whole write path. The
/// name is stem-safe-validated here (not only in `Config::validate`) so a
/// hostile name can never traverse out of the personas directory, and the
/// content is trimmed and capped at [`MAX_PERSONA_CHARS`]. Writing the same
/// name again updates the file. Returns the written path.
pub fn write_user_persona(root: &Path, name: &str, content: &str) -> std::io::Result<PathBuf> {
    if !config::persona_name_is_valid(name) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "persona name must be letters, digits, '-' or '_'",
        ));
    }
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "persona content must not be empty",
        ));
    }
    if trimmed.chars().count() > MAX_PERSONA_CHARS {
        return Err(std::io::Error::other(format!(
            "persona content exceeds {MAX_PERSONA_CHARS} characters"
        )));
    }
    std::fs::create_dir_all(root)?;
    let path = root.join(format!("{name}.md"));
    std::fs::write(&path, format!("{trimmed}\n"))?;
    Ok(path)
}

/// Delete a user-scope persona file. Stem-safe name only, so the removal
/// can never reach outside `root`; a missing file is an error the caller
/// surfaces rather than a silent success.
pub fn delete_user_persona(root: &Path, name: &str) -> std::io::Result<()> {
    if !config::persona_name_is_valid(name) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "persona name must be letters, digits, '-' or '_'",
        ));
    }
    std::fs::remove_file(root.join(format!("{name}.md")))
}

/// Resolve the persona tier for `workspace`: the workspace-scope file
/// (`<workspace>/.oxagent/personas/<name>.md`) shadows the user scope
/// (`persona_user_root`, facade-resolved), which shadows the materialized
/// bundled scope — the skills catalog's precedence rule, one tier up. A
/// name must be file-stem-safe (letters, digits, `-`, `_`) or there is no
/// persona: the check backs `Config::validate` so a hostile name can never
/// traverse out of the personas directories.
pub fn resolve_persona_path(
    workspace: &Path,
    persona: Option<&str>,
    persona_user_root: Option<&Path>,
    persona_bundled_root: Option<&Path>,
) -> Option<PathBuf> {
    let name = persona?;
    if !config::persona_name_is_valid(name) {
        return None;
    }
    let scoped = |root: &Path| {
        let path = root.join(format!("{name}.md"));
        path.is_file().then_some(path)
    };
    scoped(&workspace.join(".oxagent").join("personas"))
        .or_else(|| persona_user_root.and_then(scoped))
        .or_else(|| persona_bundled_root.and_then(scoped))
}

pub(crate) fn collect_workspace_manifests(workspace: &Path) -> Vec<String> {
    let mut manifests = Vec::new();
    collect_workspace_manifests_inner(workspace, workspace, 0, &mut manifests);
    manifests.sort();
    manifests.truncate(MAX_WORKSPACE_MANIFESTS);
    manifests
}

pub(crate) fn collect_workspace_manifests_inner(
    root: &Path,
    dir: &Path,
    depth: usize,
    manifests: &mut Vec<String>,
) {
    if depth > 3 || manifests.len() >= MAX_WORKSPACE_MANIFESTS * 2 {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || matches!(name.as_ref(), "target" | "node_modules" | "build") {
            continue;
        }

        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        if is_manifest_path(&path, file_type.is_dir()) {
            manifests.push(relative_display(root, &path));
        }

        if file_type.is_dir() {
            collect_workspace_manifests_inner(root, &path, depth + 1, manifests);
        }
    }
}

pub(crate) fn is_manifest_path(path: &Path, is_dir: bool) -> bool {
    let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };

    if is_dir {
        return false;
    }

    matches!(
        file_name,
        "Cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "Package.swift"
            | "go.mod"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "requirements.txt"
            | "Dockerfile"
            | "docker-compose.yml"
    )
}

/// Maximum depth below the workspace root for per-directory instruction
/// files (the root is depth 0). The root and per-directory name lists live in
/// [`shared::instructions`], which the durable-write guard reads too, so an
/// instruction file cannot be injectable and unguarded at once.
const MAX_INSTRUCTION_DEPTH: usize = 2;
/// Cap on the number of per-directory instruction files injected per run.
const MAX_DEEP_INSTRUCTION_FILES: usize = 8;

/// Read the first available repo-instruction file from `workspace`, returning
/// `(filename, rendered_content)` so the caller can attribute the source.
/// First-match-wins over [`REPO_INSTRUCTION_FILES`]; empty files are skipped.
pub(crate) fn read_workspace_instructions(
    workspace: &Path,
    max_instruction_file_chars: Option<usize>,
) -> Option<(&'static str, String)> {
    for name in ROOT_INSTRUCTION_FILES {
        if let Ok(content) = fs::read_to_string(workspace.join(name)) {
            if let Some(rendered) = render_instruction_content(&content, max_instruction_file_chars)
            {
                return Some((name, rendered));
            }
        }
    }
    None
}

/// Collect per-directory instruction files (`<dir>/AGENTS.md`,
/// `.cursorrules`) up to [`MAX_INSTRUCTION_DEPTH`] below `workspace`,
/// deterministic path order, capped at [`MAX_DEEP_INSTRUCTION_FILES`]. Each
/// entry carries its workspace-relative path for attribution.
pub(crate) fn read_deep_workspace_instructions(
    workspace: &Path,
    max_instruction_file_chars: Option<usize>,
) -> Vec<(String, String)> {
    let mut found = Vec::new();
    collect_deep_instructions(
        workspace,
        workspace,
        0,
        &mut found,
        max_instruction_file_chars,
    );
    found
}

fn collect_deep_instructions(
    root: &Path,
    dir: &Path,
    depth: usize,
    found: &mut Vec<(String, String)>,
    max_instruction_file_chars: Option<usize>,
) {
    if depth > MAX_INSTRUCTION_DEPTH || found.len() >= MAX_DEEP_INSTRUCTION_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut dirs = Vec::new();
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "target" | "node_modules" | "dist" | "build" | ".venv" | "__pycache__"
            )
        {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            dirs.push(path);
            continue;
        }
        // Depth 0 is the workspace root itself — its instruction files are
        // injected by `read_workspace_instructions` (first-match-wins);
        // only subdirectories contribute to the deep set.
        if depth == 0 {
            continue;
        }
        if !file_type.is_file() || !NESTED_INSTRUCTION_FILES.contains(&name.as_ref()) {
            continue;
        }
        if found.len() >= MAX_DEEP_INSTRUCTION_FILES {
            return;
        }
        if let Ok(content) = fs::read_to_string(&path) {
            if let Some(rendered) = render_instruction_content(&content, max_instruction_file_chars)
            {
                found.push((relative_display(root, &path), rendered));
            }
        }
    }
    dirs.sort();
    for dir in dirs {
        collect_deep_instructions(root, &dir, depth + 1, found, max_instruction_file_chars);
        if found.len() >= MAX_DEEP_INSTRUCTION_FILES {
            return;
        }
    }
}

/// OpenHands microagent parity: skill packages may declare `triggers`
/// keywords in their SKILL.md frontmatter; when one appears in the incoming
/// user message, the harness injects that skill's instructions into the
/// workspace brief automatically — the model gets the relevant knowledge
/// without needing to discover and call `skill_load` first. Bounded so a
/// matched skill can never balloon the prompt: at most
/// [`MAX_TRIGGERED_SKILLS`] skills, each compacted to
/// [`MAX_TRIGGERED_SKILL_CHARS`].
pub(crate) const MAX_TRIGGERED_SKILLS: usize = 3;
pub(crate) const MAX_TRIGGERED_SKILL_CHARS: usize = 4_000;

/// Per-skill character cap for the model-facing catalog line in the workspace
/// brief (progressive disclosure — catalog descriptions are trimmed to
/// ~250 chars). The full description still ships when the model calls
/// `skill_load`; this only bounds the always-present index.
pub(crate) const MAX_SKILL_BRIEF_CHARS: usize = 250;

/// The token count the auto-compaction trigger and pressure meter compare
/// against the budget. `Total`
/// counts the whole estimated history; `BodyAfterPrefix` subtracts the
/// provider-reported cached prefix from the previous turn, leaving the
/// marginal body — the part that actually costs per turn on a provider with
/// automatic prefix caching.
pub(crate) fn scope_tokens(
    estimated_tokens: usize,
    cached_prefix: Option<usize>,
    scope: config::AutoCompactTokenLimitScope,
) -> usize {
    match scope {
        config::AutoCompactTokenLimitScope::Total => estimated_tokens,
        config::AutoCompactTokenLimitScope::BodyAfterPrefix => {
            estimated_tokens.saturating_sub(cached_prefix.unwrap_or(0))
        }
    }
}

/// Collect the skills whose `triggers` keywords appear (case-insensitive
/// substring match) in `user_message`, respecting the `allowed_skills`
/// override filter, capped at [`MAX_TRIGGERED_SKILLS`]. Loads full documents
/// so the caller can inject their instructions. An empty query never matches.
pub(crate) fn triggered_skills(
    catalog: &skills::SkillCatalog,
    user_message: &str,
    allowed: Option<&[serde_json::Value]>,
) -> Vec<skills::SkillDocument> {
    let query = normalize(user_message);
    if query.is_empty() {
        return Vec::new();
    }
    catalog
        .list()
        .iter()
        .filter(|skill| {
            allowed.is_none_or(|names| names.iter().any(|name| name.as_str() == Some(&skill.name)))
        })
        .filter(|skill| {
            skill
                .triggers
                .iter()
                .any(|trigger| query.contains(&trigger.to_lowercase()))
        })
        .take(MAX_TRIGGERED_SKILLS)
        .filter_map(|skill| catalog.load(&skill.name).ok())
        .collect()
}

pub(crate) fn relative_display(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) => relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
        Err(_) => path.display().to_string(),
    }
}

/// An `io::Write` sink that discards the bytes and counts them. Pairs with
/// `serde_json::to_writer` so a serialized size needs no String/Vec
/// materialization — the estimate passes run twice per iteration over the
/// whole transcript, so their size accounting must stay allocation-free.
struct CountingSink {
    bytes: usize,
}

impl std::io::Write for CountingSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes = self.bytes.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn serialized_char_count<T: Serialize + ?Sized>(value: &T) -> usize {
    // The JSON byte length — allocation-free. For non-ASCII content this is
    // the byte count (UTF-8), not the char count; the report field is the
    // byte-level surface, and the token estimate never derives from it.
    let mut sink = CountingSink { bytes: 0 };
    serde_json::to_writer(&mut sink, value)
        .map(|_| sink.bytes)
        .unwrap_or_default()
}

pub(crate) fn usage_for_messages(messages: &[ChatMessage]) -> ContextSectionUsage {
    let serialized_chars = messages.iter().map(serialized_char_count).sum::<usize>();
    // Estimated tokens now account for image parts via the OpenAI tile formula
    // (see `MessageContent::estimated_tokens`) rather than dividing the entire
    // serialized JSON — which included the base64 data URI — by four. The prior
    // estimate over-counted an image by ~40–400×, inflating the context meter
    // and breakdown for any multimodal turn. `serialized_chars` is retained for
    // the byte-level report; `estimated_tokens` is the value the meter uses.
    let estimated_tokens = messages
        .iter()
        .map(|message| {
            // Content (text + images) costed accurately, plus the per-message
            // overhead — role framing, tool calls,
            // and reasoning — at the chars/4 rate.
            let content_tokens = message.content.estimated_tokens();
            let overhead_chars = message
                .tool_calls
                .as_ref()
                .map(serialized_char_count)
                .unwrap_or(0)
                + message.reasoning_content.as_deref().map_or(0, str::len);
            content_tokens + shared::tokens::ROLE_OVERHEAD_TOKENS + overhead_chars.div_ceil(4)
        })
        .sum();
    ContextSectionUsage {
        serialized_chars,
        estimated_tokens,
        message_count: messages.len(),
    }
}

/// Heuristic estimate of the model-visible message surface: content blocks
/// with structural overhead, role
/// framing, tool-call arguments, and reasoning. The single basis for
/// usage-anchored pressure projection — the same function prices the surface
/// at sample time and at projection time, so the delta is pure growth.
pub(crate) fn estimate_message_surface(messages: &[ChatMessage]) -> usize {
    usage_for_messages(messages).estimated_tokens
}

pub(crate) fn usage_for_tools(tools: &[ToolSchema]) -> ContextSectionUsage {
    let serialized_chars = serialized_char_count(tools);
    ContextSectionUsage {
        serialized_chars,
        estimated_tokens: serialized_chars.div_ceil(4),
        message_count: tools.len(),
    }
}

pub(crate) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// Map a hallucinated tool name to the registered tool it most likely means.
///
/// Small models blend naming conventions from other agent harnesses —
/// `todoupdate` was emitted against a surface registering both `todo` and
/// `update_plan` (a blend of the two). A named correction recovers in one
/// turn; the raw catalog listing alone made the model take a detour first.
/// Falls back to the nearest registered name for near-miss spellings
/// (edit distance ≤ 2 on the normalized names).
fn alias_suggestion(tool_name: &str, available: &[String]) -> Option<String> {
    let has = |target: &str| available.iter().any(|a| a == target);
    let normalized: String = tool_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    // Singularized once ("todoupdates" → "todoupdate") so plural hallucinations
    // hit the same table entry.
    let singular = normalized.strip_suffix('s').unwrap_or(&normalized);
    const ALIASES: &[(&[&str], &str)] = &[
        (
            &[
                "todoupdate",
                "updatetodo",
                "todowrite",
                "writetodos",
                "settodos",
                "replacetodos",
                "todoedit",
            ],
            "todo",
        ),
        (
            &["updateplans", "planupdate", "setplan", "replan", "plan"],
            "update_plan",
        ),
        (
            &[
                "bash",
                "shell",
                "terminal",
                "runcommand",
                "runcmd",
                "exec",
                "execute",
                "command",
            ],
            "process_exec",
        ),
        // Interpreter-shaped names from hosts that expose a language runtime
        // as its own tool (code interpeters, sandboxes). `process_exec` is the
        // one surface that runs a program, so the correction is a rename, not
        // a different capability.
        (
            &[
                "python",
                "python3",
                "py",
                "ipython",
                "runcode",
                "codeexec",
                "codeexecution",
                "codeinterpreter",
                "executeCode",
            ],
            "process_exec",
        ),
        (&["readfile", "openfile", "viewfile"], "read"),
        (&["writefile", "createfile"], "write"),
        (
            &["editfile", "strreplace", "stringreplace", "fileedit"],
            "edit",
        ),
        (&["applydiff", "patch"], "apply_patch"),
        (&["listfiles", "ls", "dir", "findfiles"], "glob"),
        (
            &[
                "searchfiles",
                "filesearch",
                "searchcontent",
                "ripgrep",
                "rg",
            ],
            "grep",
        ),
        (&["websearch"], "web_search"),
        (&["fetchurl", "httpget", "curl"], "web_fetch"),
    ];
    if let Some((_, canonical)) = ALIASES
        .iter()
        .find(|(aliases, _)| aliases.contains(&singular) || aliases.contains(&normalized.as_str()))
    {
        if has(canonical) {
            return Some((*canonical).to_string());
        }
    }
    available
        .iter()
        .map(|candidate| {
            let candidate_normalized: String = candidate
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            (levenshtein(&normalized, &candidate_normalized), candidate)
        })
        .filter(|(distance, _)| *distance > 0 && *distance <= 2)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| (*candidate).clone())
}

/// Classic DP edit distance (inputs are normalized ASCII by the caller).
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// The write-surface vocabulary split: `edit`/`write` are the chat pair and
/// `workspace_patch`/`apply_patch` the raw pair, and a run's surface carries one
/// or the other. A model that reaches for the other half is dropped as an
/// undeclared call and can finish with no artifact at all, so name the sibling
/// that IS on this wire.
fn write_surface_sibling(tool_name: &str, available: &[String]) -> Option<&'static str> {
    let candidates: &[&str] = match tool_name {
        "edit" | "write" | "str_replace" | "write_file" | "create_file" => {
            &["workspace_patch", "apply_patch"]
        }
        "workspace_patch" | "apply_patch" => &["edit", "write"],
        _ => return None,
    };
    candidates
        .iter()
        .copied()
        .find(|candidate| available.iter().any(|name| name == candidate))
}

pub(crate) fn undeclared_tool_result(tool_name: &str, available: &[String]) -> ToolResult {
    // Tell the model exactly which tools ARE registered so it can self-correct
    // on the next turn. A bare "not available" gives weak-tool-adherence models
    // nothing to recover toward, and they tend to abandon tool use entirely.
    let mut available = available.to_vec();
    available.sort();
    let availability = if available.is_empty() {
        "No tools are registered for this run.".to_string()
    } else {
        format!(
            "Call one of these registered tools instead: {}.",
            available.join(", ")
        )
    };
    // When the hallucinated name maps onto a registered tool (alias or
    // near-miss), name it — "did you mean" turns a wasted iteration into an
    // immediate correction.
    let suggestion = match alias_suggestion(tool_name, &available) {
        Some(suggested) => format!(" Did you mean `{suggested}`?"),
        None => match write_surface_sibling(tool_name, &available) {
            Some(sibling) => {
                format!(" This run's write surface is `{sibling}` — patch through that.")
            }
            None => String::new(),
        },
    };
    let output = include_str!("../../../prompts/undeclared-tool.md")
        .replace("{tool_name}", tool_name)
        .replace("{availability}", &availability)
        .replace("{suggestion}", &suggestion);
    ToolResult {
        tool_name: tool_name.to_string(),
        output,
        error: Some("tool_not_available".to_string()),
        data: None,
    }
}

pub(crate) fn select_guidance(guidance: &[SessionGuidance], query_terms: &[String]) -> Vec<String> {
    let query_set = query_terms.iter().cloned().collect::<HashSet<_>>();
    let mut ranked = guidance
        .iter()
        .map(|entry| {
            let haystack = format!("{} {} {}", entry.name, entry.guidance, entry.tags.join(" "));
            let score = tokenize(&haystack, 3)
                .into_iter()
                .filter(|token| query_set.contains(token))
                .count();
            (score, entry)
        })
        .collect::<Vec<_>>();

    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.name.cmp(&right.1.name))
    });

    let selected = ranked
        .iter()
        .filter(|(score, _)| *score > 0)
        .take(MAX_CONTEXT_SKILLS)
        .map(|(_, entry)| format!("{}: {}", entry.name, compact(&entry.guidance, 72)))
        .collect::<Vec<_>>();

    if selected.is_empty() {
        guidance
            .iter()
            .take(MAX_CONTEXT_SKILLS)
            .map(|entry| format!("{}: {}", entry.name, compact(&entry.guidance, 72)))
            .collect()
    } else {
        selected
    }
}

/// Stable vs volatile session-brief sections, split for prefix-cache
/// stability the same way [`WorkspaceBriefParts`] splits the workspace brief.
/// The objective (set once via `/goal` or seed, rarely changed) rides
/// pre-history; everything that mutates mid-run (todos, work-state goal,
/// checklist, guidance, alerts) moves to the post-history tail so a todo
/// update cannot invalidate the cached history prefix.
pub(crate) struct SessionBriefParts {
    /// Pre-history: the pinned objective. `None` when no objective is set.
    pub stable: Option<String>,
    /// Post-history (emitted with the workspace-state tail): todos and
    /// live work state. `None` when there is nothing volatile to say.
    pub volatile: Option<String>,
}

pub(crate) async fn build_session_brief_parts(
    memory: &Memory,
    session_id: &SessionId,
    user_message: &str,
) -> SessionBriefParts {
    let work = memory.get_work_state(session_id).await;
    let mut query_terms = tokenize(user_message, 4);

    let goal = work.as_ref().and_then(|work| {
        work.goal.clone().or_else(|| {
            work.inbox
                .iter()
                .find(|item| item.status == memory::InboxStatus::Pending)
                .map(|item| item.message.clone())
        })
    });

    let next_actions = work
        .as_ref()
        .map(|work| {
            work.checklist
                .iter()
                .filter(|item| {
                    matches!(
                        item.status,
                        ChecklistStatus::Pending | ChecklistStatus::InProgress
                    )
                })
                .take(MAX_CONTEXT_ACTIONS)
                .map(|item| {
                    if let Some(details) = &item.details {
                        format!("{} ({})", item.title, compact(details, 56))
                    } else {
                        item.title.clone()
                    }
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let recent_outcomes = work
        .as_ref()
        .map(|work| {
            work.checklist
                .iter()
                .rev()
                .filter(|item| {
                    matches!(
                        item.status,
                        ChecklistStatus::Done | ChecklistStatus::Blocked
                    )
                })
                .take(MAX_CONTEXT_OUTCOMES)
                .map(|item| {
                    let prefix = match item.status {
                        ChecklistStatus::Done => "done",
                        ChecklistStatus::Blocked => "blocked",
                        _ => "other",
                    };
                    let outcome = item
                        .outcome
                        .as_deref()
                        .map(|value| compact(value, 72))
                        .unwrap_or_else(|| "no outcome recorded".to_string());
                    format!("{}: {} ({})", prefix, item.title, outcome)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    if let Some(goal) = &goal {
        query_terms.extend(tokenize(goal, 4));
    }
    for action in &next_actions {
        query_terms.extend(tokenize(action, 4));
    }
    if let Some(work) = &work {
        for inbox_item in work
            .inbox
            .iter()
            .filter(|item| item.status == memory::InboxStatus::Pending)
            .take(2)
        {
            query_terms.extend(tokenize(&inbox_item.message, 4));
        }
    }
    query_terms.sort();
    query_terms.dedup();

    let guidance = work
        .as_ref()
        .map(|work| {
            if query_terms.is_empty() {
                work.guidance
                    .iter()
                    .take(MAX_CONTEXT_SKILLS)
                    .map(|entry| format!("{}: {}", entry.name, compact(&entry.guidance, 72)))
                    .collect::<Vec<_>>()
            } else {
                select_guidance(&work.guidance, &query_terms)
            }
        })
        .unwrap_or_default();

    let alerts = work
        .as_ref()
        .map(|work| {
            let mut alerts = Vec::new();
            let pending_inbox = work
                .inbox
                .iter()
                .filter(|item| item.status == memory::InboxStatus::Pending)
                .count();
            if pending_inbox > 0 {
                alerts.push(format!("{} pending inbox item(s)", pending_inbox));
            }
            if work.worker.status == WorkerStatus::Blocked {
                alerts.push("worker blocked until requeued".to_string());
            }
            if let Some(error) = &work.worker.last_error {
                alerts.push(format!("last error: {}", compact(error, 72)));
            }
            alerts
        })
        .unwrap_or_default();

    // F-SWARM-11: the swarm run's durable progress ledger rides the volatile
    // half while its run is live. The orchestrator appends a wave entry every
    // drain; re-injecting it after history means compaction can shed the wave
    // digests from the transcript without shedding the outcomes the planner
    // still integrates against ("planner forgets wave 2 during wave 4").
    // Gated on the session's LATEST swarm run being live and matching the
    // ledger's run id, so the block disappears the moment the run terminalizes
    // and a stale ledger from an earlier launch never leaks into later turns.
    let mut ledger_section: Option<String> = None;
    if let Some(meta) = memory.get_session_metadata(session_id).await {
        if let Some(ledger) = shared::swarm::SwarmLedger::load(&meta) {
            if let Ok(runs) = memory.list_swarm_runs_for_session(session_id, 1).await {
                if let Some(latest) = runs.first() {
                    if latest.status == "running" && latest.run_id == ledger.run_id {
                        ledger_section = Some(ledger.render_context_block());
                    }
                }
            }
        }
    }

    if goal.is_none()
        && next_actions.is_empty()
        && guidance.is_empty()
        && recent_outcomes.is_empty()
        && alerts.is_empty()
        && ledger_section.is_none()
        && memory
            .get_session_metadata(session_id)
            .await
            .is_none_or(|m| {
                shared::types::session_objective(&m).is_none()
                    && shared::types::session_todos(&m).is_empty()
            })
    {
        return SessionBriefParts {
            stable: None,
            volatile: None,
        };
    }

    // Stable: the operator-pinned (locked) objective. `/goal` and PATCH are
    // the only writers and both lock, so a locked objective cannot change
    // between runs and is safe to sit before the cached history prefix.
    // The render is verbatim (no whitespace collapse — markdown goals must
    // not be mangled) up to a generous cap: the `@`-mentioned goal documents
    // folded in by `cmd_goal` routinely run far past a one-line budget, and
    // beheading them defeats the feature's own headline. Unlocked rows
    // (direct metadata writes) ride the volatile tail — anything that
    // mutates an unlocked objective must never re-bill the cached prefix.
    let mut stable_sections: Vec<String> = Vec::new();

    // Volatile: everything that can change between iterations of a single
    // run. Emitted AFTER history (with the workspace-state tail) so a todo
    // update or a work-state change re-bills only the tail, never the
    // cached history prefix beneath it.
    let mut volatile_sections: Vec<String> = Vec::new();

    if let Some(meta) = memory.get_session_metadata(session_id).await {
        if let Some(objective) = shared::types::session_objective(&meta) {
            if shared::types::objective_is_locked(&meta) {
                stable_sections.push(format!(
                    "Session Brief\nObjective: {}",
                    shared::text::ellipsize(&objective, MAX_GOAL_OBJECTIVE_CHARS)
                ));
            } else {
                volatile_sections.push(format!("Objective: {}", compact(&objective, 200)));
            }
        }
    }

    // Goal-mode status line: the goal row's volatile half (status +
    // iteration + budget usage). The objective text itself rides the stable
    // brief above; only this mutable state re-bills the tail.
    if let Ok(Some(goal_row)) = memory.session_goal(session_id).await {
        volatile_sections.push(format!(
            "Goal: {} · iteration {} · {}",
            goal_row.status.as_str(),
            goal_row.iteration,
            goal_usage_line(&goal_row),
        ));
    }

    if let Some(goal) = goal {
        volatile_sections.push(format!("Goal: {}", compact(&goal, 96)));
    }

    // Agent-owned progress tracking (Win 2): the todo list is re-injected every
    // turn so the model sees its own progress (pending / in-progress / done)
    // surviving compaction. Read from session metadata (`oxagent.todos`).
    if let Some(meta) = memory.get_session_metadata(session_id).await {
        let todos = shared::types::session_todos(&meta);
        if !todos.is_empty() {
            let pending: Vec<&str> = todos
                .iter()
                .filter(|t| t.status == "pending")
                .map(|t| t.title.as_str())
                .collect();
            let in_progress: Vec<&str> = todos
                .iter()
                .filter(|t| t.status == "in_progress")
                .map(|t| t.title.as_str())
                .collect();
            let done_count = todos.iter().filter(|t| t.status == "done").count();
            let mut todo_lines = Vec::new();
            if !in_progress.is_empty() {
                todo_lines.push(format!("In progress: {}", in_progress.join("; ")));
            }
            if !pending.is_empty() {
                todo_lines.push(format!(
                    "Remaining ({}): {}",
                    pending.len(),
                    pending.join("; ")
                ));
            }
            if done_count > 0 {
                todo_lines.push(format!("Done: {} item(s)", done_count));
            }
            if !todo_lines.is_empty() {
                volatile_sections.push(format!("Todos — {}", todo_lines.join(" | ")));
            }
        }
    }
    if !next_actions.is_empty() {
        volatile_sections.push(format!("Next: {}", next_actions.join(" | ")));
    }
    if !guidance.is_empty() {
        volatile_sections.push(format!("Guidance: {}", guidance.join(" | ")));
    }
    if !recent_outcomes.is_empty() {
        volatile_sections.push(format!("Recent: {}", recent_outcomes.join(" | ")));
    }
    if !alerts.is_empty() {
        volatile_sections.push(format!("Alerts: {}", alerts.join(" | ")));
    }
    if let Some(ledger) = ledger_section {
        volatile_sections.push(ledger);
    }

    SessionBriefParts {
        stable: (!stable_sections.is_empty()).then(|| stable_sections.join("\n")),
        volatile: (!volatile_sections.is_empty())
            .then(|| format!("Session State\n{}", volatile_sections.join("\n"))),
    }
}

pub(crate) fn augment_current_user_message(
    workspace: &Path,
    user_message: &str,
    attachments: &[MessageAttachment],
    images_inline: bool,
    audio_inline: bool,
) -> String {
    augment_user_message_with_mode(
        workspace,
        user_message,
        attachments,
        images_inline,
        audio_inline,
    )
}

pub(crate) fn augment_user_message(
    workspace: &Path,
    user_message: &str,
    attachments: &[MessageAttachment],
) -> String {
    augment_user_message_with_mode(workspace, user_message, attachments, false, false)
}

pub(crate) fn augment_user_message_with_mode(
    workspace: &Path,
    user_message: &str,
    attachments: &[MessageAttachment],
    images_inline: bool,
    audio_inline: bool,
) -> String {
    let mut prompt = user_message.trim().to_string();
    let has_inline_images = images_inline
        && attachments
            .iter()
            .any(|attachment| attachment.kind == AttachmentKind::Image);
    let has_inline_audio = audio_inline
        && attachments
            .iter()
            .any(|attachment| attachment.kind == AttachmentKind::Audio);
    if attachments.is_empty() {
        return prompt;
    }

    if has_inline_images {
        if !prompt.is_empty() {
            prompt.push_str("\n\n");
        }
        prompt.push_str(include_str!("../../../prompts/attachment-inline.md"));
    }
    if has_inline_audio {
        if !prompt.is_empty() {
            prompt.push_str("\n\n");
        }
        prompt.push_str(include_str!("../../../prompts/attachment-audio-inline.md"));
    }

    let attachment_block = attachments
        .iter()
        .map(|attachment| {
            format_attachment_for_prompt(workspace, attachment, images_inline, audio_inline)
        })
        .collect::<Vec<_>>()
        .join("\n");

    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    prompt.push_str(include_str!("../../../prompts/attachment-files.md"));
    prompt.push_str(&attachment_block);
    prompt
}

/// How much of a text attachment's content is injected into the prompt (an
/// `@`-mention picked from the workspace): enough for the model to act on
/// the file, small enough that a handful of mentions cannot blow the context
/// budget. The full file stays one `read` away.
pub const MAX_TEXT_ATTACHMENT_CHARS: usize = 8_000;
/// Byte bound backing [`MAX_TEXT_ATTACHMENT_CHARS`] — the file is streamed up
/// to this size before the char-bound compaction, so a giant file never
/// enters memory whole.
const MAX_TEXT_ATTACHMENT_READ_BYTES: usize = 32 * 1_024;

/// Char cap on the injected locked objective (project-memory parity). The
/// verbatim render replaces the old 200-char compact line, which beheaded
/// the `@`-mentioned goal documents `cmd_goal` folds in — a goal document
/// almost always falls past 200 chars, defeating the feature's own
/// headline.
pub(crate) const MAX_GOAL_OBJECTIVE_CHARS: usize = 2_048;

/// The volatile goal-tail usage fragment: `12.4k / 50.0k tokens` when a budget
/// is set, `12.4k tokens used` when unbounded. Tiers escalate k → m → b so a
/// billion-token budget never reads "1200.0m".
fn goal_usage_line(goal: &shared::goal::SessionGoal) -> String {
    fn fmt_tokens(tokens: i64) -> String {
        if (1_000..1_000_000).contains(&tokens) {
            let k = tokens as f64 / 1_000.0;
            format!("{k:.1}k")
        } else if (1_000_000..1_000_000_000).contains(&tokens) {
            format!("{:.1}m", tokens as f64 / 1_000_000.0)
        } else if tokens >= 1_000_000_000 {
            format!("{:.1}b", tokens as f64 / 1_000_000_000.0)
        } else {
            format!("{tokens}")
        }
    }
    let used = fmt_tokens(goal.tokens_used);
    match goal.token_budget {
        Some(budget) if budget > 0 => format!("{used} / {} tokens", fmt_tokens(budget)),
        _ => format!("{used} tokens used"),
    }
}

/// Read a text attachment's content for prompt injection (and for the
/// `/goal` document bridge). The file is read fresh each build so a file the
/// agent has since edited surfaces its current content, not a stale
/// snapshot — historical replay therefore shifts when the file changes,
/// which trades a slice of prefix-cache stability for accuracy. `None` when
/// the file is missing, unreadable, or not UTF-8 (the caller renders a
/// fallback line; this never fails a run).
pub fn text_attachment_excerpt(workspace: &Path, attachment: &MessageAttachment) -> Option<String> {
    let resolved = resolve_attachment_path(workspace, attachment).ok()?;
    let bytes = std::fs::File::open(&resolved)
        .and_then(|mut file| {
            use std::io::Read;
            let mut buffer = Vec::new();
            file.by_ref()
                .take(MAX_TEXT_ATTACHMENT_READ_BYTES as u64)
                .read_to_end(&mut buffer)?;
            Ok(buffer)
        })
        .ok()?;
    let truncated_by_read = bytes.len() as u64 >= MAX_TEXT_ATTACHMENT_READ_BYTES as u64;
    let text = String::from_utf8(bytes).ok()?;
    let truncated = truncated_by_read || text.chars().count() > MAX_TEXT_ATTACHMENT_CHARS;
    let mut excerpt = compact(&text, MAX_TEXT_ATTACHMENT_CHARS);
    if truncated {
        excerpt.push_str(&format!(
            "\n… [truncated — full file at `{}`; use the read tool for the rest]",
            attachment.path
        ));
    }
    if excerpt.is_empty() {
        None
    } else {
        Some(excerpt)
    }
}

/// Resolve an attachment's path against the session workspace, rejecting
/// escapes. Absolute paths must already live inside the workspace (the
/// uploads ingest flow guarantees this); relative paths resolve against it.
pub fn resolve_attachment_path(
    workspace: &Path,
    attachment: &MessageAttachment,
) -> Result<PathBuf> {
    let path = PathBuf::from(&attachment.path);
    let resolved = if path.is_absolute() {
        path
    } else {
        workspace.join(path)
    };
    let canonical_workspace = workspace.canonicalize().map_err(|error| {
        Error::Tool(format!(
            "Failed to resolve workspace '{}': {}",
            workspace.display(),
            error
        ))
    })?;
    let resolved = resolved.canonicalize().map_err(|error| {
        Error::Tool(format!(
            "Failed to resolve attachment '{}': {}",
            attachment.path, error
        ))
    })?;
    if resolved.starts_with(&canonical_workspace) {
        Ok(resolved)
    } else {
        Err(Error::Tool(format!(
            "Attachment '{}' resolves outside workspace",
            attachment.name
        )))
    }
}

pub(crate) fn format_attachment_for_prompt(
    workspace: &Path,
    attachment: &MessageAttachment,
    images_inline: bool,
    audio_inline: bool,
) -> String {
    match attachment.kind {
        AttachmentKind::Image => {
            if images_inline {
                // Image pixels are already embedded in the multimodal message;
                // do NOT leak any OCR text excerpt so the model inspects the
                // actual image pixels instead of reading extracted text.
                format!(
                    "- Image `{}` is attached directly in this message.",
                    attachment.name
                )
            } else {
                format!(
                    "- Prior image `{}` is stored at `{}` but is not attached to this model input.",
                    attachment.name, attachment.path
                )
            }
        }
        AttachmentKind::Audio => {
            if audio_inline {
                format!(
                    "- Audio `{}` is attached directly in this message. Listen to it directly.",
                    attachment.name
                )
            } else {
                format!(
                    "- Prior audio `{}` is stored at `{}` but is not attached to this model input.",
                    attachment.name, attachment.path
                )
            }
        }
        AttachmentKind::Text => {
            // Sentinel markers rather than code fences: markdown bodies often
            // contain ``` of their own, and the model reads these blocks
            // positionally.
            let excerpt = text_attachment_excerpt(workspace, attachment)
                .or_else(|| {
                    attachment
                        .text_excerpt
                        .as_deref()
                        .map(|text| compact(text, MAX_TEXT_ATTACHMENT_CHARS))
                        .filter(|text| !text.is_empty())
                })
                .unwrap_or_else(|| {
                    format!(
                        "(file `{}` is no longer readable — it may have been moved or deleted)",
                        attachment.path
                    )
                });
            format!(
                "- File `{}` (attached via @{}), excerpt between markers:\n<<<file: {}\n{}\n>>>end file: {}",
                attachment.path, attachment.path, attachment.path, excerpt, attachment.path
            )
        }
    }
}

pub(crate) fn attachment_mime_type(attachment: &MessageAttachment) -> &'static str {
    match attachment.mime_type.as_deref().or_else(|| {
        PathBuf::from(&attachment.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| match extension.to_ascii_lowercase().as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "webp" => "image/webp",
                "bmp" => "image/bmp",
                "tif" | "tiff" => "image/tiff",
                _ => "image/png",
            })
    }) {
        Some(mime) => match mime {
            "image/png" => "image/png",
            "image/jpeg" | "image/jpg" => "image/jpeg",
            "image/gif" => "image/gif",
            "image/webp" => "image/webp",
            "image/bmp" => "image/bmp",
            "image/tif" | "image/tiff" => "image/tiff",
            _ => "image/png",
        },
        None => "image/png",
    }
}

#[cfg(test)]
mod tests;
