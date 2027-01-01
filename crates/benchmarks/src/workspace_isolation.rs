//! Generic per-run workspace isolation.
//!
//! Extracted from the coding jobs system so benchmark tasks and isolated
//! session runs can reuse the same git worktree / copy preparation.

use anyhow::Context;
use shared::error::{Error, Result};
use std::fs;
use std::path::{Path, Path as FilePath, PathBuf};
use std::process::Command;

/// How the isolated workspace was prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceStrategy {
    GitWorktree,
    Copy,
}

/// Root of all per-run benchmark workspace dirs: `$TMPDIR/oxagent/benchmark-workspaces`.
/// Each run gets a subdir named `safe_component(run_id)`; cells live under that.
pub fn benchmark_workspaces_root() -> PathBuf {
    std::env::temp_dir()
        .join("oxagent")
        .join("benchmark-workspaces")
}

/// Remove a run's workspace dir and prune detached-worktree admin entries left
/// in the fixture repos.
///
/// Idempotent: a no-op if the dir is already gone (failure-path and
/// queued-cancel cases created no workspaces). `repo_roots` are the fixture
/// source repositories whose worktrees were used by this run's cells — passing
/// them lets `git worktree prune` clean the `.git/worktrees/<name>/` admin
/// entries that `remove_dir_all` leaves behind. Pass empty when the set is
/// unknown (crash recovery); stale admin entries are cosmetic only and ignored
/// by git. Best-effort: errors are logged, never returned.
pub fn teardown_benchmark_workspaces(run_id: &str, repo_roots: &[String]) {
    let run_dir = benchmark_workspaces_root().join(safe_component(run_id));
    if run_dir.exists() {
        if let Err(error) = fs::remove_dir_all(&run_dir) {
            tracing::warn!(
                run_id = %run_id,
                path = %run_dir.display(),
                error = %error,
                "failed to remove benchmark workspace dir; it will be left on disk"
            );
        }
    }
    for repo_root in repo_roots {
        if let Err(error) = run_git(repo_root, &["worktree", "prune"]) {
            tracing::warn!(
                repo_root = %repo_root,
                error = %error,
                "git worktree prune failed; stale admin entries may linger"
            );
        }
    }
}

/// A prepared isolated workspace for a single run.
#[derive(Debug, Clone)]
pub struct PreparedWorkspace {
    pub project_root: String,
    pub workspace_path: String,
    pub workspace_strategy: WorkspaceStrategy,
    pub branch_name: Option<String>,
    pub base_revision: Option<String>,
}

/// Resolve the source directory declared by a benchmark fixture.
///
/// Inline fixtures run against the configured workspace. Workspace fixtures
/// are relative to that workspace and may not escape it through `..` or a
/// symlink. Archive fixtures are intentionally unsupported until extraction
/// can be made deterministic and safe.
pub fn resolve_fixture_root(
    configured_workspace: &FilePath,
    fixture_kind: &str,
    fixture_ref: Option<&str>,
) -> std::result::Result<String, String> {
    let base = configured_workspace
        .canonicalize()
        .with_context(|| format!("resolving {}", configured_workspace.display()))
        .map_err(|error| error.to_string())?;
    if !base.is_dir() {
        return Err(format!("{} is not a directory", base.display()));
    }

    let resolved = match fixture_kind.trim() {
        "inline" => {
            if fixture_ref.is_some_and(|value| !value.trim().is_empty()) {
                return Err("inline fixtures may not set fixture_ref".to_string());
            }
            base
        }
        "workspace" => {
            let reference = fixture_ref
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "workspace fixtures require fixture_ref".to_string())?;
            let relative = PathBuf::from(reference);
            if relative.is_absolute() {
                return Err("workspace fixture_ref must be relative".to_string());
            }
            let candidate = base.join(relative).canonicalize().map_err(|error| {
                format!("resolving workspace fixture_ref '{reference}': {error}")
            })?;
            if !candidate.starts_with(&base) {
                return Err("workspace fixture_ref escapes the configured workspace".to_string());
            }
            candidate
        }
        "archive" => return Err("archive benchmark fixtures are not supported".to_string()),
        other => return Err(format!("unsupported benchmark fixture_kind '{other}'")),
    };
    if !resolved.is_dir() {
        return Err(format!("{} is not a directory", resolved.display()));
    }
    Ok(real_path(&resolved).to_string_lossy().to_string())
}

/// Prepare an isolated workspace for a run.
///
/// If `project_root` is inside a git repository *and exists at HEAD*, creates a
/// detached worktree. Otherwise copies the directory tree and records a local
/// git baseline. This lets generated or ignored fixture directories run without
/// requiring users to commit them before benchmarking. The workspace is created
/// under `runs_root/run_id`.
pub fn prepare_workspace(
    project_root: &str,
    run_id: &str,
    runs_root: &FilePath,
    fixture_kind: &str,
) -> std::result::Result<PreparedWorkspace, String> {
    fs::create_dir_all(runs_root)
        .with_context(|| format!("creating run root {}", runs_root.display()))
        .map_err(|error| error.to_string())?;

    let run_dir = runs_root.join(safe_component(run_id));
    if run_dir.exists() {
        return Err(format!(
            "Run workspace already exists at {}",
            run_dir.display()
        ));
    }

    if let Some(repo_root) = git_repo_root(project_root) {
        // A benchmark cell must never be a detached worktree of the
        // workspace's own checkpoint shadow repo (`<workspace>/.oxagent/
        // checkpoints-git/` — its worktree *is* the configured workspace).
        // The shadow HEAD is a moving auto-checkpoint baseline that includes
        // live workspace state, so worktrees inherit other cells' writes and
        // Deletions and the fixture layout breaks (sweep: the
        // refactor cell saw phantom parallel-modules files and a missing
        // README — verdict flipped 1/1 → 0/3 with no definition change).
        // Fall through to the isolated copy strategy for shadow-repo
        // workspaces.
        // Marker: the shadow repo's state dir lives at the repo root whenever
        // checkpointing has run there (the workspace's own `.git` doubles as
        // the shadow gitdir, so a gitdir-string check would miss it).
        let is_checkpoint_shadow = Path::new(&repo_root)
            .join(".oxagent/checkpoints-git")
            .is_dir();
        let base_revision = git_stdout(&repo_root, &["rev-parse", "HEAD"])?;
        if !is_checkpoint_shadow
            && fixture_exists_in_revision(&repo_root, project_root, &base_revision)
        {
            return prepare_git_worktree(&repo_root, project_root, &base_revision, &run_dir);
        }
        // Copy-strategy fixture-integrity guard: a cell
        // copies the source fixture, so a polluted source (tracked fixture
        // files modified in the workspace repo — e.g. a prior cell's
        // workspace_patch leaking into the checkpoint shadow repo's worktree)
        // silently measures the wrong fixture. The refactor fixture was
        // Polluted this way across –15: services were already
        // "fixed" in the source, every cell copied the already-fixed files,
        // the acceptance suite passed instantly, and the task scored 0/6 —
        // a floor that did not exist (big brains pass 3/3 on the correct
        // fixture). Fail loudly instead of measuring garbage.
        //
        // The guard checks ONLY the fixture subtree: a checkpoint shadow
        // repo's worktree IS the live workspace, so unrelated uncommitted
        // state is its normal operating condition — but the committed
        // fixture subtree must be pristine, or the copy measures the wrong
        // files.
        //
        // Workspace fixtures only: an inline task's source is the live
        // configured workspace itself, whose dirtiness is the operator's
        // normal working state — there is no committed "fixture subtree" to
        // protect, and no prior cell can pollute the source (cells write to
        // isolated dirs). Guarding inline sources broke workspace-needing
        // tasks whenever the configured workspace is itself a git repo root:
        // the subtree check resolved to an empty pathspec and `git status
        // --porcelain -- ""` fatals (finding: bracket_validation
        // scored floor 0/3 — a prepare-time git fatal, not a model failure).
        if fixture_kind == "workspace" && fixture_has_uncommitted_changes(&repo_root, project_root)?
        {
            return Err(format!(
                "fixture '{project_root}' has uncommitted modifications in {repo_root}; \
                 refusing to measure a polluted fixture (polluted \
                 fixtures silently produced a false task floor)"
            ));
        }
    }
    prepare_copy_workspace(project_root, &run_dir)
}

/// Whether the fixture directory (or its subtree) has uncommitted changes in
/// the containing git repo. A fixture that diverges from its committed state
/// is polluted — measuring it would grade the wrong files.
fn fixture_has_uncommitted_changes(
    repo_root: &str,
    project_root: &str,
) -> std::result::Result<bool, String> {
    let project = real_path(Path::new(project_root));
    let repo = real_path(Path::new(repo_root));
    let relative = project
        .strip_prefix(&repo)
        .map_err(|_| format!("fixture '{project_root}' is not inside repo '{repo_root}'"))?;
    let rel_str = git_path(relative);
    // `git status --porcelain -- ""` fatals with "empty string is not a valid
    // pathspec". When the fixture IS the repo root (workspace fixture with
    // `fixture_ref = "."`), check the whole working tree instead.
    let output = if relative.as_os_str().is_empty() {
        git_stdout(repo_root, &["status", "--porcelain"])?
    } else {
        git_stdout(repo_root, &["status", "--porcelain", "--", &rel_str])?
    };
    Ok(output.lines().any(|line| {
        let line = line.trim_start();
        // Untracked additions report as `??` — skip them.
        !line.starts_with("??") && !line.is_empty()
    }))
}

/// Real path of `path` in the plain spelling git prints.
///
/// `std::fs::canonicalize` returns a verbatim `\\?\C:\...` path on Windows
/// while `git rev-parse --show-toplevel` prints `C:/...`. Comparing the two
/// spellings never matches, so every containment check below runs BOTH sides
/// through this helper — otherwise a fixture inside a real repo looks outside
/// its own repo root and the cell silently drops to the copy strategy.
fn real_path(path: &Path) -> PathBuf {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved)
}

/// Drop the Windows verbatim prefix (`\\?\`) `std::fs::canonicalize` adds,
/// folding `\\?\UNC\server\share` back to `\\server\share`. A path without
/// the prefix comes back unchanged.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let plain = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        return path.to_path_buf();
    };
    PathBuf::from(plain)
}

/// Render a relative path in git's slash-separated spelling.
///
/// Git pathspecs take `/` on every platform; a Windows path rendered with
/// backslashes is read as escape sequences and matches nothing, which would
/// silently skip both the pollution guard and the fixture lookup.
fn git_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Create a detached git worktree at `run_dir` from HEAD.
fn prepare_git_worktree(
    repo_root: &str,
    project_root: &str,
    base_revision: &str,
    run_dir: &FilePath,
) -> std::result::Result<PreparedWorkspace, String> {
    let source = real_path(Path::new(repo_root));
    let project = real_path(Path::new(project_root));
    let relative_project = project.strip_prefix(&source).unwrap_or(FilePath::new(""));
    let run_dir_str = run_dir.to_string_lossy().to_string();
    run_git(
        repo_root,
        &["worktree", "add", "--detach", &run_dir_str, base_revision],
    )?;

    let workspace_path = run_dir.join(relative_project);
    Ok(PreparedWorkspace {
        project_root: project.to_string_lossy().to_string(),
        workspace_path: workspace_path.to_string_lossy().to_string(),
        workspace_strategy: WorkspaceStrategy::GitWorktree,
        branch_name: None,
        base_revision: Some(base_revision.to_string()),
    })
}

/// Whether the declared fixture directory exists in a given revision. A
/// directory materialized outside Git (such as an ignored generated fixture)
/// cannot be represented by a detached worktree, so it must use copy
/// isolation instead.
fn fixture_exists_in_revision(repo_root: &str, project_root: &str, revision: &str) -> bool {
    let project = real_path(Path::new(project_root));
    let repo = real_path(Path::new(repo_root));
    let relative = match project.strip_prefix(&repo) {
        Ok(path) => path,
        Err(_) => return false,
    };
    if relative.as_os_str().is_empty() {
        return true;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["ls-tree", "--name-only", revision, "--"])
        .arg(git_path(relative))
        .output();
    matches!(output, Ok(output) if output.status.success() && !output.stdout.is_empty())
}

/// Copy the project directory tree to `run_dir`.
fn prepare_copy_workspace(
    project_root: &str,
    run_dir: &FilePath,
) -> std::result::Result<PreparedWorkspace, String> {
    copy_dir_all(&PathBuf::from(project_root), run_dir).map_err(|error| error.to_string())?;
    let base_revision = initialize_copy_baseline(run_dir)?;
    Ok(PreparedWorkspace {
        project_root: project_root.to_string(),
        workspace_path: run_dir.to_string_lossy().to_string(),
        workspace_strategy: WorkspaceStrategy::Copy,
        branch_name: None,
        // The copy baseline is a real git repo; its root commit is the
        // reference for agent work. Recording it means committed changes
        // (swarm_apply integration commits) count as changed files.
        base_revision: Some(base_revision),
    })
}

/// Prepare an empty isolated cell workspace for an `inline` fixture.
///
/// An inline task declares no fixture content — the prompt is the fixture — so
/// the cell starts from an empty tree with its own baseline commit. Copying
/// the live configured workspace instead would seed the cell with the
/// operator's files and any earlier cell's leftovers, and those would then be
/// measured as this cell's output (an inline page task found a previous run's
/// `pagoda.html` sitting in the shared workspace and "rewrote" it).
pub(crate) fn prepare_empty_workspace(
    runs_root: &FilePath,
    workspace_id: &str,
) -> std::result::Result<PreparedWorkspace, String> {
    fs::create_dir_all(runs_root)
        .map_err(|error| format!("creating run root {}: {error}", runs_root.display()))?;
    let run_dir = runs_root.join(safe_component(workspace_id));
    if run_dir.exists() {
        return Err(format!(
            "Run workspace already exists at {}",
            run_dir.display()
        ));
    }
    fs::create_dir_all(&run_dir)
        .map_err(|error| format!("creating cell workspace {}: {error}", run_dir.display()))?;
    let base_revision = initialize_copy_baseline(&run_dir)?;
    let workspace_path = run_dir.to_string_lossy().to_string();
    Ok(PreparedWorkspace {
        project_root: workspace_path.clone(),
        workspace_path,
        workspace_strategy: WorkspaceStrategy::Copy,
        branch_name: None,
        base_revision: Some(base_revision),
    })
}

/// Restore a cell workspace to the fixture state it was prepared from.
///
/// Samples of one cell share its prepared workspace, so without this every
/// sample after the first starts from the previous sample's finished answer: it
/// reads the artifact, polishes it, and the cell's k samples become one attempt
/// reviewed k times. Resetting to the base revision discards the previous
/// sample's writes — tracked, untracked, and nested repositories — while leaving
/// ignored runtime state (`.oxagent/`, caches) that is seed or noise rather than
/// sample output.
pub fn reset_workspace_to_baseline(
    workspace: &PreparedWorkspace,
) -> std::result::Result<(), String> {
    let base_revision = workspace.base_revision.as_deref().ok_or_else(|| {
        format!(
            "workspace {} has no base revision to reset to",
            workspace.workspace_path
        )
    })?;
    run_git(
        &workspace.workspace_path,
        &["reset", "--hard", "--quiet", base_revision],
    )?;
    run_git(&workspace.workspace_path, &["clean", "-ffd", "--quiet"])
}

/// Returns the baseline commit hash (so `collect_changed_files` /
/// `collect_changes_diff` can diff committed agent work — e.g. a swarm_apply
/// integration commit — against it, not just working-tree dirt).
fn initialize_copy_baseline(workspace: &FilePath) -> std::result::Result<String, String> {
    let cwd = workspace.to_string_lossy();
    run_git(&cwd, &["init", "--quiet"])?;
    // Keep generated/agent-owned state out of the baseline repo's index:
    // `.oxagent/` (the checkpoint shadow repo, project memory, spool) would
    // otherwise surface as a broken gitlink the moment the agent's checkpoint
    // tools create it — `git status`/`git diff` (swarm_apply's integration
    // read) then fail with "'.oxagent/checkpoints-git/.git' not recognized as
    // a git repository". Python `__pycache__` is interpreter noise, not a
    // scored change. Mirroring the shadow repo's own always-on safety block
    // keeps the workspace git healthy for every mutation-adjacent tool.
    let exclude = workspace.join(".git/info/exclude");
    std::fs::write(&exclude, ".oxagent/\n__pycache__/\n*.pyc\n")
        .map_err(|error| format!("writing .git/info/exclude: {error}"))?;
    run_git(&cwd, &["add", "--all"])?;
    run_git(
        &cwd,
        &[
            "-c",
            "user.name=OxAgent",
            "-c",
            "user.email=benchmark@localhost",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "benchmark fixture baseline",
        ],
    )?;
    // `git commit` prints its human summary to stdout, not the hash — read the
    // hash back via rev-parse so the baseline is a clean object id.
    let baseline = git_stdout(&cwd, &["rev-parse", "HEAD"])?;
    let baseline = baseline.trim().to_string();
    if baseline.is_empty() {
        return Err("benchmark fixture baseline commit produced no hash".to_string());
    }
    Ok(baseline)
}

/// Recursively copy a directory tree.
/// Copy a directory tree into a fresh cell workspace, skipping git and
/// runtime-state machinery: `.git` (a real repo dir or — for checkpoint-shadow
/// workspaces — a gitdir-pointer file, which would resolve to the *source*
/// repo from inside the cell) and `.oxagent/` (the shadow repo, spool,
/// checkpoints gitdir) — with ONE carve-out: `.oxagent/project-memory.md` is
/// fixture seed content, the model-curated memory the brief injects, so it
/// copies (F-DP-56). The cell's own baseline is created fresh by
/// `initialize_copy_baseline`; copying the source's git state would either
/// fail (pointer file → `.git/info/exclude` ENOTDIR) or make the cell's git
/// Operations reach back into the source workspace.
///
/// Symlinks are recreated as the same link (same target string) instead of
/// being followed or rejected: a fixture's virtualenv is a forest of links
/// (`.venv/bin/python` → interpreter, site-packages → relative dirs), and
/// following them would copy host files into the "isolated" cell or loop on
/// link cycles, while bailing made any venv-carrying fixture unrunnable.
/// Recreating the link never traverses it, so an out-of-tree absolute target
/// stays a link the cell resolves at use time — the same contract the source
/// workspace already had.
pub fn copy_dir_all(source: &FilePath, destination: &FilePath) -> anyhow::Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("creating {}", destination.display()))?;
    for entry in fs::read_dir(source).with_context(|| format!("reading {}", source.display()))? {
        let entry = entry?;
        let file_name = entry.file_name();
        if file_name == ".git" {
            continue;
        }
        if file_name == ".oxagent" {
            // Project memory is seed content (the brief injects it); the
            // rest of `.oxagent/` — shadow repo, spool, checkpoints gitdir —
            // is runtime state and stays excluded.
            copy_project_memory_seed(&entry.path(), &destination.join(".oxagent"))?;
            continue;
        }
        let path = entry.path();
        let target = destination.join(file_name);
        let metadata = entry
            .path()
            .symlink_metadata()
            .with_context(|| format!("reading metadata for {}", path.display()))?;
        if metadata.file_type().is_symlink() {
            let link_target = fs::read_link(&path)
                .with_context(|| format!("reading symlink {}", path.display()))?;
            recreate_symlink(&link_target, &target).with_context(|| {
                format!(
                    "recreating symlink {} -> {}",
                    path.display(),
                    link_target.display()
                )
            })?;
            continue;
        }
        if metadata.is_dir() {
            copy_dir_all(&path, &target)?;
        } else {
            fs::copy(&path, &target)
                .with_context(|| format!("copying {} to {}", path.display(), target.display()))?;
        }
    }
    Ok(())
}

/// The one `.oxagent/` entry that is fixture seed content: the model-curated
/// project memory (`agent::project_memory_tools::PROJECT_MEMORY_REL`) the
/// brief injects. Everything else under `.oxagent/` is runtime state.
const PROJECT_MEMORY_SEED_FILE: &str = "project-memory.md";

fn copy_project_memory_seed(
    source_oxagent: &FilePath,
    target_oxagent: &FilePath,
) -> anyhow::Result<()> {
    let source_memory = source_oxagent.join(PROJECT_MEMORY_SEED_FILE);
    if !source_memory.is_file() {
        return Ok(());
    }
    fs::create_dir_all(target_oxagent)
        .with_context(|| format!("creating {}", target_oxagent.display()))?;
    let target_memory = target_oxagent.join(PROJECT_MEMORY_SEED_FILE);
    fs::copy(&source_memory, &target_memory).with_context(|| {
        format!(
            "copying {} to {}",
            source_memory.display(),
            target_memory.display()
        )
    })?;
    Ok(())
}

/// Recreate a symlink at `destination` pointing at the same target string as
/// the source link. Windows distinguishes file from directory symlinks at
/// creation time; an OS-level refusal (privileges, unsupported filesystem)
/// errors loudly rather than silently degrading the fixture.
#[cfg_attr(not(any(unix, windows)), allow(unused_variables))]
fn recreate_symlink(link_target: &std::path::Path, destination: &FilePath) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(link_target, destination)?;
    }
    #[cfg(windows)]
    {
        if link_target.is_dir() {
            std::os::windows::fs::symlink_dir(link_target, destination)?;
        } else {
            std::os::windows::fs::symlink_file(link_target, destination)?;
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        anyhow::bail!("symlink recreation is unsupported on this platform");
    }
    Ok(())
}

/// Collect changed files (git status --porcelain) from a workspace.
pub fn collect_changed_files(workspace_path: &str) -> Result<Vec<String>> {
    collect_changed_files_since(workspace_path, None)
}

/// Working-tree dirt **plus** files changed since a baseline revision.
///
/// `git status --porcelain` alone misses committed agent work: `swarm_apply`
/// integrates child changes with a git commit, so a delegation task's cell
/// workspace can be clean while the modules it produced live in commits past
/// the baseline. `requires_changed_file`/`required_changed_paths` then grade
/// "no changes" despite a successful integration. Passing the prepared
/// workspace's `base_revision` (now recorded for copy strategy too) folds
/// `git diff <base>..HEAD --name-only` into the set.
pub fn collect_changed_files_since(
    workspace_path: &str,
    base_revision: Option<&str>,
) -> Result<Vec<String>> {
    git_repo_root_for_workspace(workspace_path)
        .ok_or_else(|| Error::Gateway("workspace is not inside a git repository".to_string()))?;

    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_path)
        .args(["status", "--porcelain"])
        .output()
        .map_err(|error| Error::Gateway(format!("git status failed: {error}")))?;
    if !output.status.success() {
        return Err(Error::Gateway(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut files: Vec<String> = stdout.lines().filter_map(parse_changed_file_line).collect();
    if let Some(base) = base_revision.filter(|base| !base.is_empty()) {
        if let Some(committed) = git_stdout(workspace_path, &["diff", "--name-only", base, "HEAD"])
            .ok()
            .filter(|output| !output.trim().is_empty())
        {
            for path in committed
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
            {
                if !files.iter().any(|existing| existing == path) {
                    files.push(path.to_string());
                }
            }
        }
    }
    Ok(files)
}

/// Resolve the current HEAD revision of a workspace's git repository.
///
/// For the detached worktree used by benchmark runs this starts at `base_revision`; if
/// verification or the agent itself commits, it advances past it. Returns `None` when the
/// workspace isn't inside a git repository (the copy-workspace strategy has no git history).
pub fn collect_head_revision(workspace_path: &str) -> Option<String> {
    git_repo_root_for_workspace(workspace_path)
        .and_then(|root| git_stdout(&root, &["rev-parse", "HEAD"]).ok())
}

/// Upper bound on the captured diff. Diffs larger than this are truncated with
/// a marker so the receipt stays usable; the full patch remains reconstructable
/// from `base_revision` + git history. Tool-call args are capped at 1 MB
/// (`MAX_PATCH_BYTES`), so this sits comfortably alongside them.
const MAX_CHANGES_DIFF_BYTES: usize = 512 * 1024;

/// Collect the full diff of a workspace's changes vs the baseline commit,
/// including newly-created (untracked) files. Captured so the isolated
/// workspace dir can be torn down post-run without losing the agent's produced
/// code — covers every mutation mechanism (`workspace_patch`, shell edits,
/// formatter/test-runner writes), not just `workspace_patch` args.
///
/// Uses `git add -A --intent-to-add` so untracked files appear in the diff
/// without staging their content, then `git diff HEAD`. The intent-to-add
/// markers are removed afterwards so `git status` / `collect_changed_files`
/// still report the same paths they would have before this call. Returns
/// `None` when the workspace isn't inside a git repo or produced no changes.
/// Truncates at [`MAX_CHANGES_DIFF_BYTES`] with a trailing marker.
pub fn collect_changes_diff(workspace_path: &str) -> Result<Option<String>> {
    if git_repo_root_for_workspace(workspace_path).is_none() {
        return Ok(None);
    }
    // Make untracked files visible in `git diff HEAD` without staging content.
    // Best-effort: if this fails (e.g. empty repo), the diff still captures
    // modifications to tracked files.
    let _ = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_path)
        .args(["add", "-A", "--intent-to-add"])
        .output();
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_path)
        .args(["diff", "HEAD"])
        .output()
        .map_err(|error| Error::Gateway(format!("git diff HEAD failed: {error}")))?;
    // Reset intent-to-add markers so `git status` is unaffected for later calls.
    let _ = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_path)
        .args(["reset", "--quiet", "--"])
        .output();
    if !output.status.success() {
        return Err(Error::Gateway(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let mut diff = String::from_utf8_lossy(&output.stdout).to_string();
    if diff.trim().is_empty() {
        return Ok(None);
    }
    if diff.len() > MAX_CHANGES_DIFF_BYTES {
        diff.truncate(MAX_CHANGES_DIFF_BYTES);
        diff.push_str("\n\n… diff truncated at ");
        diff.push_str(&MAX_CHANGES_DIFF_BYTES.to_string());
        diff.push_str(" bytes; reconstruct the full patch from base_revision + git history");
    }
    Ok(Some(diff))
}

/// Parse a single `git status --porcelain` line into a file path.
fn parse_changed_file_line(line: &str) -> Option<String> {
    if line.len() < 4 {
        return None;
    }
    let path = line[3..].trim();
    if let Some((_, renamed_to)) = path.split_once("->") {
        return Some(renamed_to.trim().to_string());
    }
    Some(path.to_string())
}

fn git_repo_root_for_workspace(workspace_path: &str) -> Option<String> {
    git_stdout(workspace_path, &["rev-parse", "--show-toplevel"]).ok()
}

/// Resolve the git repository root enclosing `project_root`, or `None` when
/// the path isn't inside a git repo. Public so the runner can accumulate the
/// fixture repos whose worktrees back a run (for teardown pruning).
pub fn git_repo_root(project_root: &str) -> Option<String> {
    git_stdout(project_root, &["rev-parse", "--show-toplevel"]).ok()
}

fn git_stdout(project_root: &str, args: &[&str]) -> std::result::Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(project_root)
        .args(args)
        .output()
        .with_context(|| format!("running git in {}", project_root))
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_git(project_root: &str, args: &[&str]) -> std::result::Result<(), String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(project_root)
        .args(args)
        .output()
        .with_context(|| format!("running git in {}", project_root))
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Sanitize a string into a safe filesystem path component.
pub fn safe_component(value: &str) -> String {
    let mut component = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if component.is_empty() {
        component = "session".to_string();
    }
    component
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use uuid::Uuid;

    #[test]
    fn safe_component_replaces_path_punctuation() {
        assert_eq!(safe_component("abc/def"), "abc-def");
        assert_eq!(safe_component("  "), "session");
        assert_eq!(safe_component("test_session-123"), "test_session-123");
    }

    #[test]
    fn parse_changed_file_line_handles_rename() {
        assert_eq!(
            parse_changed_file_line("R  old.txt -> new.txt").as_deref(),
            Some("new.txt")
        );
    }

    #[test]
    fn strip_verbatim_prefix_drops_the_windows_device_prefix() {
        // Pure string logic, so the Windows spelling is checked here even
        // though the verifier runs on macOS: `canonicalize` returns
        // `\\?\C:\...` while git prints `C:/...`.
        assert_eq!(
            strip_verbatim_prefix(FilePath::new(r"\\?\C:\Users\runner\repo")),
            PathBuf::from(r"C:\Users\runner\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(FilePath::new(r"\\?\UNC\server\share\repo")),
            PathBuf::from(r"\\server\share\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(FilePath::new("/home/runner/repo")),
            PathBuf::from("/home/runner/repo")
        );
    }

    #[test]
    fn git_path_renders_slash_separated_relative_paths() {
        assert_eq!(
            git_path(FilePath::new("fixtures/private-suite")),
            "fixtures/private-suite"
        );
        assert_eq!(git_path(FilePath::new("")), "");
    }

    #[test]
    fn fixture_resolution_rejects_escape_and_archive() {
        let root = TempDir::new().unwrap();
        fs::create_dir(root.path().join("fixture")).unwrap();
        assert!(resolve_fixture_root(root.path(), "workspace", Some("fixture")).is_ok());
        assert!(resolve_fixture_root(root.path(), "workspace", Some("../outside")).is_err());
        assert!(resolve_fixture_root(root.path(), "archive", Some("fixture.zip")).is_err());
    }

    #[test]
    fn copied_workspace_reports_only_changes_after_baseline() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "before").unwrap();
        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            source.path().to_str().unwrap(),
            "copy-test",
            runs.path(),
            "workspace",
        )
        .unwrap();
        assert!(collect_changed_files(&prepared.workspace_path)
            .unwrap()
            .is_empty());
        fs::write(
            PathBuf::from(&prepared.workspace_path).join("input.txt"),
            "after",
        )
        .unwrap();
        assert_eq!(
            collect_changed_files(&prepared.workspace_path).unwrap(),
            vec!["input.txt"]
        );
    }

    #[test]
    fn collect_changed_files_since_includes_committed_agent_work() {
        // A swarm_apply integration commits child changes; `git status` alone
        // then reports a clean tree while the produced modules live in commits
        // past the baseline. The base-aware collector must count them.
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "tracked").unwrap();
        let run_id = format!("test-base-aware-{}", Uuid::new_v4());
        let prepared = prepare_into_real_root(source.path(), &run_id);
        let base = prepared.base_revision.as_deref().unwrap_or_default();
        assert!(
            !base.is_empty(),
            "copy baseline must record its commit hash"
        );
        assert!(collect_changed_files(&prepared.workspace_path)
            .unwrap()
            .is_empty());
        // Simulate swarm_apply: write a module and commit it past the baseline.
        let ws = PathBuf::from(&prepared.workspace_path);
        fs::write(ws.join("mod_a.py"), "def a(): return 1\n").unwrap();
        let cwd = prepared.workspace_path.clone();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "integrate mod_a",
            ],
        )
        .unwrap();
        // Plain status-based collection misses the committed module…
        assert!(collect_changed_files(&prepared.workspace_path)
            .unwrap()
            .is_empty());
        // …the base-aware collection sees it.
        assert_eq!(
            collect_changed_files_since(&prepared.workspace_path, Some(base)).unwrap(),
            vec!["mod_a.py"]
        );
        teardown_benchmark_workspaces(&run_id, &[]);
    }

    #[test]
    fn git_fixture_uses_detached_worktree_and_preserves_subdirectory_root() {
        let source = TempDir::new().unwrap();
        fs::create_dir(source.path().join("fixture")).unwrap();
        fs::write(source.path().join("fixture/input.txt"), "tracked").unwrap();
        let cwd = source.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        )
        .unwrap();

        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            source.path().join("fixture").to_str().unwrap(),
            "git-test",
            runs.path(),
            "workspace",
        )
        .unwrap();
        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::GitWorktree);
        assert!(prepared.branch_name.is_none());
        assert!(PathBuf::from(&prepared.workspace_path)
            .join("input.txt")
            .is_file());
        assert_eq!(
            git_stdout(&prepared.workspace_path, &["branch", "--show-current"]).unwrap(),
            ""
        );
    }

    #[test]
    fn reset_workspace_restores_the_fixture_for_the_next_sample() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("seed.txt"), "seed").unwrap();
        fs::create_dir_all(source.path().join("nested")).unwrap();
        fs::write(source.path().join("nested/brief.md"), "brief").unwrap();
        let runs = TempDir::new().unwrap();
        let run_id = format!("test-reset-copy-{}", Uuid::new_v4());
        let prepared = prepare_workspace(
            source.path().to_str().unwrap(),
            &run_id,
            runs.path(),
            "workspace",
        )
        .unwrap();
        let cell = PathBuf::from(&prepared.workspace_path);
        // One sample's output: an overwritten fixture file, a new artifact, and
        // a deleted fixture file.
        fs::write(cell.join("seed.txt"), "sample one output").unwrap();
        fs::write(cell.join("pagoda.html"), "<!doctype html>").unwrap();
        fs::remove_file(cell.join("nested/brief.md")).unwrap();

        reset_workspace_to_baseline(&prepared).unwrap();

        assert_eq!(fs::read_to_string(cell.join("seed.txt")).unwrap(), "seed");
        assert_eq!(
            fs::read_to_string(cell.join("nested/brief.md")).unwrap(),
            "brief"
        );
        assert!(
            !cell.join("pagoda.html").exists(),
            "a sample's artifact must not reach the next sample"
        );
    }

    #[test]
    fn reset_workspace_restores_a_detached_worktree_cell() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("seed.txt"), "seed").unwrap();
        let cwd = source.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        )
        .unwrap();
        let runs = TempDir::new().unwrap();
        let run_id = format!("test-reset-worktree-{}", Uuid::new_v4());
        let prepared = prepare_workspace(
            source.path().to_str().unwrap(),
            &run_id,
            runs.path(),
            "workspace",
        )
        .unwrap();
        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::GitWorktree);
        let cell = PathBuf::from(&prepared.workspace_path);
        fs::write(cell.join("seed.txt"), "sample one output").unwrap();
        fs::write(cell.join("artifact.html"), "<!doctype html>").unwrap();

        reset_workspace_to_baseline(&prepared).unwrap();

        assert_eq!(fs::read_to_string(cell.join("seed.txt")).unwrap(), "seed");
        assert!(!cell.join("artifact.html").exists());
    }

    #[test]
    fn checkpoint_shadow_workspace_uses_copy_not_worktree() {
        // The configured workspace doubles as the checkpoint shadow repo's
        // worktree (`.oxagent/checkpoints-git/`). Its HEAD is a moving
        // auto-checkpoint baseline, so benchmark cells must NOT be detached
        // worktrees of it — cells would inherit other cells' writes and the
        // Fixture layout breaks (sweep finding: the refactor cell
        // flipped 1/1 → 0/3 with no definition change). prepare_workspace
        // must fall through to the isolated copy strategy.
        let ws = TempDir::new().unwrap();
        let fixture = ws.path().join("fixtures/private-suite/refactor");
        fs::create_dir_all(fixture.join("src")).unwrap();
        fs::write(fixture.join("README.md"), "refactor fixture").unwrap();
        fs::write(fixture.join("src/config.py"), "RETRY_BUDGET = 3").unwrap();
        let cwd = ws.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        // Convert the workspace into the checkpoint-shadow layout: the gitdir
        // moves under `.oxagent/checkpoints-git/` and the workspace becomes its
        // worktree via a `.git` pointer file.
        fs::create_dir_all(ws.path().join(".oxagent")).unwrap();
        fs::rename(
            ws.path().join(".git"),
            ws.path().join(".oxagent/checkpoints-git"),
        )
        .unwrap();
        fs::write(
            ws.path().join(".git"),
            format!("gitdir: {}/.oxagent/checkpoints-git\n", ws.path().display()),
        )
        .unwrap();
        // Sanity: git resolves the workspace as a repo whose gitdir is the
        // shadow — the condition prepare_workspace must detect.
        assert!(git_stdout(&cwd, &["rev-parse", "--git-dir"])
            .unwrap()
            .contains(".oxagent/checkpoints-git"));
        // Without the fix this returns GitWorktree (the fixture is committed
        // at HEAD); with it the cell gets the isolated copy.
        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            fixture.to_str().unwrap(),
            "shadow-run",
            runs.path(),
            "workspace",
        )
        .unwrap();
        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::Copy);
        assert!(PathBuf::from(&prepared.workspace_path)
            .join("README.md")
            .is_file());
        assert!(PathBuf::from(&prepared.workspace_path)
            .join("src/config.py")
            .is_file());
    }

    #[test]
    fn polluted_fixture_is_refused_not_measured() {
        // Finding: a cell copies the source fixture, so a polluted
        // source (tracked files modified in the workspace repo — e.g. a prior
        // cell's workspace_patch leaking into the checkpoint shadow repo's
        // worktree) silently measures the wrong fixture. The refactor fixture
        // Was polluted this way across –15: services were already
        // "fixed" in the source, every cell copied the already-fixed files,
        // the acceptance suite passed instantly, and the task scored 0/6 — a
        // floor that did not exist (big brains pass 3/3 on the correct
        // fixture). prepare_workspace must fail loudly instead.
        let ws = TempDir::new().unwrap();
        let fixture = ws.path().join("fixtures/python-project");
        fs::create_dir_all(&fixture).unwrap();
        fs::write(fixture.join("main.py"), "VALUE = 1").unwrap();
        let cwd = ws.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        // Convert the workspace into the checkpoint-shadow layout (gitdir
        // moves under .oxagent/checkpoints-git) so prepare_workspace falls
        // Through to the copy strategy — the exact path the
        // pollution rode in on. A committed fixture alone would take the
        // worktree path (which checks out HEAD clean) and never reach the
        // guard.
        fs::create_dir_all(ws.path().join(".oxagent")).unwrap();
        fs::rename(
            ws.path().join(".git"),
            ws.path().join(".oxagent/checkpoints-git"),
        )
        .unwrap();
        fs::write(
            ws.path().join(".git"),
            format!("gitdir: {}/.oxagent/checkpoints-git\n", ws.path().display()),
        )
        .unwrap();
        // Pollute: modify a tracked fixture file without committing.
        fs::write(fixture.join("main.py"), "VALUE = 2").unwrap();

        let runs = TempDir::new().unwrap();
        let result = prepare_workspace(
            fixture.to_str().unwrap(),
            "polluted-run",
            runs.path(),
            "workspace",
        );
        assert!(
            result.is_err(),
            "polluted fixture must be refused, not measured"
        );
        let message = result.unwrap_err();
        assert!(
            message.contains("uncommitted modifications"),
            "error should name the pollution: {message}"
        );
        assert!(
            message.contains("refusing to measure a polluted fixture"),
            "error should explain the refusal: {message}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn copy_strategy_recreates_symlinks_instead_of_failing() {
        // A fixture's virtualenv is a forest of links; the copy must recreate
        // each link (same target string) — never follow it into host files,
        // never bail on it.
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("main.py"), "print(1)\n").unwrap();
        fs::create_dir_all(source.path().join("pkg")).unwrap();
        fs::write(source.path().join("pkg/lib.py"), "VALUE = 1\n").unwrap();

        // Relative link resolving inside the tree.
        std::os::unix::fs::symlink("main.py", source.path().join("python")).unwrap();
        // Absolute link pointing outside the tree.
        let outside = TempDir::new().unwrap();
        fs::write(outside.path().join("interp"), "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("interp"), source.path().join("python3"))
            .unwrap();
        // Dangling link.
        std::os::unix::fs::symlink("nowhere", source.path().join("dangling")).unwrap();
        // Directory link — must be recreated as a link, not descended into.
        std::os::unix::fs::symlink("pkg", source.path().join("pkg_link")).unwrap();

        let destination = TempDir::new().unwrap();
        let target = destination.path().join("cell");
        copy_dir_all(source.path(), &target).expect("venv-carrying fixture copies");

        for (name, expected) in [
            ("python", std::path::Path::new("main.py")),
            ("python3", &outside.path().join("interp")),
            ("dangling", std::path::Path::new("nowhere")),
            ("pkg_link", std::path::Path::new("pkg")),
        ] {
            let link = target.join(name);
            let metadata = link.symlink_metadata().expect("link present");
            assert!(metadata.file_type().is_symlink(), "{name} must stay a link");
            assert_eq!(
                fs::read_link(&link).unwrap(),
                expected,
                "{name} must point at the same target string"
            );
        }
        // `pkg_link` staying a link (asserted above) is itself the proof the
        // copy never descended into it — but pin the sibling fact too: the
        // real directory the link points at copies normally.
        assert!(
            target.join("pkg/lib.py").is_file(),
            "the real directory behind the link still copies normally"
        );
    }

    // F-DP-56: `.oxagent/project-memory.md` is fixture SEED content (the
    // brief injects it), so the copy delivers exactly that one file into the
    // cell; every other `.oxagent/` entry (shadow repo, spool, checkpoints
    // gitdir) stays excluded runtime machinery, and `.git` stays excluded.
    #[test]
    fn copy_delivers_project_memory_seed_but_skips_runtime_state() {
        let source = TempDir::new().unwrap();
        fs::create_dir_all(source.path().join(".oxagent")).unwrap();
        fs::write(
            source.path().join(".oxagent/project-memory.md"),
            "- API base path: /api/v2\n",
        )
        .unwrap();
        fs::create_dir_all(source.path().join(".oxagent/spool")).unwrap();
        fs::write(source.path().join(".oxagent/spool/leftover.txt"), "runtime").unwrap();
        fs::create_dir_all(source.path().join(".git")).unwrap();
        fs::write(source.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(source.path().join("config.py"), "DEBUG = False\n").unwrap();

        let destination = TempDir::new().unwrap();
        let target = destination.path().join("cell");
        copy_dir_all(source.path(), &target).expect("fixture copies");

        let memory = target.join(".oxagent/project-memory.md");
        assert!(
            memory.is_file(),
            "the project-memory seed must land in the cell workspace"
        );
        let seeded = fs::read_to_string(&memory).unwrap();
        assert!(seeded.contains("/api/v2"), "seed content intact: {seeded}");
        assert!(
            !target.join(".oxagent/spool").exists(),
            "runtime spool state stays excluded"
        );
        assert!(!target.join(".git").exists(), ".git stays excluded");
        assert!(target.join("config.py").is_file(), "ordinary files copy");
    }

    #[test]
    fn inline_task_on_dirty_repo_root_workspace_prepares_cleanly() {
        // Finding: bracket_validation scored floor 0/3 across three
        // profiles — every cell failed at prepare with `git status
        // --porcelain -- ""` → "empty string is not a valid pathspec",
        // because the configured workspace was itself a git repo root and the
        // fixture-integrity guard ran against an empty relative path. The
        // guard exists to protect committed *workspace fixtures*; an inline
        // task's source is the live workspace (operator dirt is its normal
        // state, and no prior cell can pollute it — cells write to isolated
        // Dirs). Reproduce the exact layout: a checkpoint-shadow
        // workspace (gitdir under `.oxagent/checkpoints-git`) that IS the repo
        // root, with uncommitted tracked changes + an inline task → the copy
        // path must prepare without the empty-pathspec fatal.
        let ws = TempDir::new().unwrap();
        fs::write(ws.path().join("work.py"), "VALUE = 1").unwrap();
        let cwd = ws.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        // Convert to the checkpoint-shadow layout (as in the polluted test).
        fs::create_dir_all(ws.path().join(".oxagent")).unwrap();
        fs::rename(
            ws.path().join(".git"),
            ws.path().join(".oxagent/checkpoints-git"),
        )
        .unwrap();
        fs::write(
            ws.path().join(".git"),
            format!("gitdir: {}/.oxagent/checkpoints-git\n", ws.path().display()),
        )
        .unwrap();
        // Operator dirt: a tracked modification + an untracked file.
        fs::write(ws.path().join("work.py"), "VALUE = 2").unwrap();
        fs::write(ws.path().join("scratch.txt"), "wip").unwrap();

        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            ws.path().to_str().unwrap(),
            "inline-run",
            runs.path(),
            "inline",
        )
        .unwrap();
        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::Copy);
        assert!(PathBuf::from(&prepared.workspace_path)
            .join("work.py")
            .is_file());
    }

    #[test]
    fn workspace_fixture_at_repo_root_still_refused_when_polluted() {
        // Belt-and-braces for `fixture_ref = "."`: the guard must still fire
        // for workspace fixtures whose subtree IS the repo root — the empty-
        // relative branch checks the whole working tree instead of fatalling
        // on an empty pathspec.
        let ws = TempDir::new().unwrap();
        fs::write(ws.path().join("main.py"), "VALUE = 1").unwrap();
        let cwd = ws.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        fs::write(ws.path().join("main.py"), "VALUE = 2").unwrap();

        // Shadow layout so the copy path (where the guard lives) is taken —
        // a committed fixture at a plain repo root would take the worktree
        // path, which checks out HEAD clean and never reaches the guard.
        fs::create_dir_all(ws.path().join(".oxagent")).unwrap();
        fs::rename(
            ws.path().join(".git"),
            ws.path().join(".oxagent/checkpoints-git"),
        )
        .unwrap();
        fs::write(
            ws.path().join(".git"),
            format!("gitdir: {}/.oxagent/checkpoints-git\n", ws.path().display()),
        )
        .unwrap();

        let runs = TempDir::new().unwrap();
        let result = prepare_workspace(
            ws.path().to_str().unwrap(),
            "root-fixture-run",
            runs.path(),
            "workspace",
        );
        assert!(
            result.is_err(),
            "a polluted workspace fixture at the repo root must still be refused"
        );
        assert!(
            result.unwrap_err().contains("uncommitted modifications"),
            "error should name the pollution"
        );
    }

    #[test]
    fn untracked_git_fixture_uses_copy_baseline() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("README.md"), "tracked").unwrap();
        let cwd = source.path().to_string_lossy();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        let fixture = source.path().join("fixtures/python-project");
        fs::create_dir_all(&fixture).unwrap();
        fs::write(fixture.join("main.py"), "print('hello')").unwrap();

        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            fixture.to_str().unwrap(),
            "copy-fixture",
            runs.path(),
            "workspace",
        )
        .unwrap();

        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::Copy);
        assert!(PathBuf::from(&prepared.workspace_path)
            .join("main.py")
            .is_file());
        assert!(collect_changed_files(&prepared.workspace_path)
            .unwrap()
            .is_empty());
    }

    // --- Teardown lifecycle ---

    /// Prepare a workspace into the real `benchmark_workspaces_root()` for a
    /// given `run_id`, so [`teardown_benchmark_workspaces`] can find it. Returns
    /// the prepared workspace. Tests own cleanup via teardown.
    fn prepare_into_real_root(source: &FilePath, run_id: &str) -> PreparedWorkspace {
        let runs_root = benchmark_workspaces_root().join(safe_component(run_id));
        fs::create_dir_all(benchmark_workspaces_root()).unwrap();
        // `prepare_workspace` errors if the run dir exists; remove a stale one
        // so the test is order-independent.
        if runs_root.exists() {
            fs::remove_dir_all(&runs_root).unwrap();
        }
        prepare_workspace(
            source.to_str().unwrap(),
            "target-0-task-0",
            &runs_root,
            "workspace",
        )
        .unwrap()
    }

    #[test]
    fn teardown_removes_copy_strategy_workspace() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "before").unwrap();
        let run_id = format!("test-teardown-copy-{}", Uuid::new_v4());
        let prepared = prepare_into_real_root(source.path(), &run_id);
        assert!(PathBuf::from(&prepared.workspace_path).exists());
        let run_dir = benchmark_workspaces_root().join(safe_component(&run_id));
        assert!(run_dir.exists());

        teardown_benchmark_workspaces(&run_id, &[]);

        assert!(!run_dir.exists(), "teardown must remove the run dir");
        assert!(!PathBuf::from(&prepared.workspace_path).exists());
    }

    #[test]
    fn teardown_removes_git_worktree_workspace_and_prunes_admin() {
        // Set up a fixture repo with one committed file.
        let source = TempDir::new().unwrap();
        fs::create_dir(source.path().join("fixture")).unwrap();
        fs::write(source.path().join("fixture/input.txt"), "tracked").unwrap();
        let cwd = source.path().to_string_lossy().to_string();
        run_git(&cwd, &["init", "--quiet"]).unwrap();
        run_git(&cwd, &["add", "--all"]).unwrap();
        run_git(
            &cwd,
            &[
                "-c",
                "user.name=OxAgent",
                "-c",
                "user.email=benchmark@localhost",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        )
        .unwrap();
        let repo_root = git_repo_root(&cwd).unwrap();

        let run_id = format!("test-teardown-worktree-{}", Uuid::new_v4());
        let prepared = prepare_into_real_root(&source.path().join("fixture"), &run_id);
        assert_eq!(prepared.workspace_strategy, WorkspaceStrategy::GitWorktree);
        let run_dir = benchmark_workspaces_root().join(safe_component(&run_id));
        assert!(run_dir.exists());

        teardown_benchmark_workspaces(&run_id, std::slice::from_ref(&repo_root));

        assert!(!run_dir.exists(), "teardown must remove the run dir");
        // `git worktree prune` removes admin entries for gone worktrees. After
        // prune, `git worktree list` should not reference the removed dir.
        let list = git_stdout(&repo_root, &["worktree", "list"]).unwrap();
        assert!(
            !list.contains(&run_id),
            "prune should drop the worktree admin entry; got: {list}"
        );
    }

    #[test]
    fn teardown_is_a_noop_when_dir_is_missing() {
        // A run that never created workspaces (acquire-failure, queued-cancel)
        // must not error. Idempotency also covers double-teardown.
        teardown_benchmark_workspaces("test-teardown-nonexistent", &[]);
        // No panic == pass. Re-affirm it's truly gone (and never existed).
        let run_dir = benchmark_workspaces_root().join("test-teardown-nonexistent");
        assert!(!run_dir.exists());
    }

    #[test]
    fn re_prepare_succeeds_after_teardown() {
        // The crash-resume correctness property: a run torn down at startup
        // recovery must be re-preparable. Before teardown existed, the stale
        // dir tripped `prepare_workspace`'s "already exists" guard and broke
        // every unfinished cell on resume.
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "v1").unwrap();
        let run_id = format!("test-teardown-reprepare-{}", Uuid::new_v4());
        let first = prepare_into_real_root(source.path(), &run_id);
        assert!(PathBuf::from(&first.workspace_path).exists());

        teardown_benchmark_workspaces(&run_id, &[]);

        // Re-preparing the same run_id must now succeed.
        let second = prepare_into_real_root(source.path(), &run_id);
        assert!(PathBuf::from(&second.workspace_path).exists());

        teardown_benchmark_workspaces(&run_id, &[]);
    }

    #[test]
    fn collect_changes_diff_returns_none_when_unchanged() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "before").unwrap();
        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            source.path().to_str().unwrap(),
            "diff-clean",
            runs.path(),
            "workspace",
        )
        .unwrap();
        // Fresh baseline, no edits: no diff.
        assert_eq!(
            collect_changes_diff(&prepared.workspace_path).unwrap(),
            None
        );
    }

    #[test]
    fn collect_changes_diff_captures_edits() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("input.txt"), "before").unwrap();
        let runs = TempDir::new().unwrap();
        let prepared = prepare_workspace(
            source.path().to_str().unwrap(),
            "diff-edit",
            runs.path(),
            "workspace",
        )
        .unwrap();
        // Edit a tracked file + add a new one.
        fs::write(
            PathBuf::from(&prepared.workspace_path).join("input.txt"),
            "after",
        )
        .unwrap();
        fs::write(
            PathBuf::from(&prepared.workspace_path).join("new.txt"),
            "added",
        )
        .unwrap();

        let diff = collect_changes_diff(&prepared.workspace_path)
            .unwrap()
            .unwrap();
        assert!(
            diff.contains("diff --git"),
            "diff should be a git patch: {diff}"
        );
        assert!(diff.contains("-before"), "diff should show removed line");
        assert!(diff.contains("+after"), "diff should show added line");
        assert!(diff.contains("+added"), "diff should include the new file");
    }
}
