//! Git worktree and repo-status primitives for isolated agent runs.
//!
//! A focused leaf crate (depends only on `shared`) providing:
//!
//! - [`repo_status`] / [`repo_is_clean`] / [`current_head`] / [`dirty_files`] —
//!   read the state of a git repo (used by the workspace brief, Project
//!   Explorer, and integration safety checks).
//! - [`Worktree::create`] / [`Worktree::dispose`] — a detached worktree under
//!   OxAgent's central OS data dir, with branch cleanup on dispose. The
//!   lifecycle the Grug Swarm hierarchy (Part 2) builds its per-Grug
//!   isolation on.
//! - [`cherry_pick`] — apply a commit onto a repo, aborting on conflict so the
//!   target repo is never left mid-merge. Used by Part 2's integration flow.
//!
//! Central worktree location decision (per `docs/grug-swarm.md` §1.1): worktrees
//! live under `<data_dir>/oxagent/worktrees/<run_id>/`, not inside the user's
//! repo. This avoids polluting the user's tree, is consistent with where OxAgent
//! keeps its DB and config, survives repo moves, and gives one place to GC
//! stale worktrees. Git's own `.git/worktrees/` bookkeeping in the source repo
//! still links everything back correctly regardless of the on-disk path.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use shared::error::{Error, Result};

mod artifact;
mod branch;
mod checkpoint;
mod cherry_pick;
mod ignore;
mod status;
mod worktree;

pub use artifact::{
    capture_worktree_artifact, commit_all, commit_at_ref, create_ref, delete_ref,
    is_capture_excluded_path, ref_name, stage_all_filtered, ArtifactStatus, WorktreeArtifact,
};
pub use branch::{create_branch_at, current_branch, has_remote, push_branch};
pub use checkpoint::{DiffOutcome, RestoreOutcome, ShadowRepo, Snapshot};
pub use cherry_pick::{cherry_pick, CherryPickResult};
pub use ignore::{ignored_paths, is_ignored, is_tracked, repo_identity};
pub use status::{
    current_head, diff_head_material, dirty_files, repo_is_clean, repo_status, repo_toplevel,
    strip_verbatim_prefix, RepoStatus,
};
pub use worktree::{CarriedChanges, Worktree};

/// Run `git -C <repo> <args>` and return its stdout on success.
///
/// On non-zero exit, returns `Error::Tool` with the trimmed stderr so the
/// caller surfaces a useful message. The git invocation inherits the ambient
/// environment (for `PATH`, `GIT_*` overrides, etc.) but sets no stdin.
async fn run_git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = tokio_git(repo, args).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git -C {} {} failed: {}",
            repo.display(),
            args.join(" "),
            stderr
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Like [`run_git`], but returns the raw [`Output`] so the caller can inspect
/// the exit status without it being flattened into an error. Used by
/// [`cherry_pick`] where a non-zero exit is the conflict signal, not an error.
async fn run_git_raw(repo: &Path, args: &[&str]) -> Result<Output> {
    tokio_git(repo, args).await
}

/// Spawn `git -C <repo> <args>` and await it. Captures stdout + stderr; does
/// not inherit the parent's stdio. Kills the child if the runtime drops the
/// future **or** the call exceeds [`GIT_COMMAND_TIMEOUT`].
async fn tokio_git(repo: &Path, args: &[&str]) -> Result<Output> {
    tokio_git_with_timeout(repo, args, GIT_COMMAND_TIMEOUT, &[], None).await
}

/// Upper bound on a single async `git` subprocess call, for every async git
/// spawn in this crate — the `git -C <repo>` shape and the checkpoint shadow
/// repo's `--git-dir`/`--work-tree` shape alike. A hung git (stuck network
/// mount, credential prompt, filesystem stall) would block the whole agent
/// turn indefinitely: `repo_status` runs in the workspace brief on every
/// context build, and the auto-checkpoint before every mutation spawns here
/// too. 60s is generous for local operations (large-repo `status`/`diff`,
/// shadow-repo `add`/`commit`) while bounding the stall; the child is killed
/// on expiry.
pub(crate) const GIT_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// [`tokio_git`] with an explicit timeout — the parameterization the timeout
/// test uses (a fake slow `git` + a 1s bound proves kill-on-expiry without
/// waiting the full production bound). `env_overrides` are applied to the
/// **child only**, which is how the timeout test puts a fake `git` first on
/// the child's PATH without mutating this process's environment — the
/// environment is process-global, so a mutation here would redirect every
/// other test in the crate that spawns git.
async fn tokio_git_with_timeout(
    repo: &Path,
    args: &[&str],
    timeout: std::time::Duration,
    env_overrides: &[(&str, std::ffi::OsString)],
    input: Option<&[u8]>,
) -> Result<Output> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    cmd.envs(env_overrides.iter().map(|(key, value)| (*key, value)));
    cmd.stdin(if input.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    // `kill_on_drop` kills the child when the timed-out output future drops,
    // so a hung git can never outlive this call.
    let run = async {
        use tokio::io::AsyncWriteExt;
        let mut child = cmd.spawn()?;
        let pipe = child.stdin.take();
        let write = async {
            if let (Some(mut pipe), Some(bytes)) = (pipe, input) {
                pipe.write_all(bytes).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        let (_, output) = tokio::try_join!(write, child.wait_with_output())?;
        Ok::<_, std::io::Error>(output)
    };
    let output = tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| {
            Error::Tool(format!(
                "git -C {} {} timed out after {:?} (child killed)",
                repo.display(),
                args.join(" "),
                timeout
            ))
        })?
        .map_err(|e| {
            Error::Tool(format!(
                "failed to spawn git -C {} {}: {}",
                repo.display(),
                args.join(" "),
                e
            ))
        })?;
    Ok(output)
}

/// Process-wide lock shared by ALL tests in this crate that manipulate the
/// process-global `OXAGENT_WORKTREES_ROOT` env var. `std::sync::Mutex` (not
/// tokio) because `set_var` is sync and we need cross-thread serialization —
/// `#[tokio::test]` uses a current-thread runtime, so holding this guard
/// across `.await` is safe. Shared between `worktree::tests` and
/// `artifact::tests` so they don't race on the env var.
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fixtures shared by this crate's test modules.
#[cfg(test)]
pub(crate) mod test_support {
    /// Take the crate-wide env lock. A panicking test poisons the mutex; the
    /// guard is recovered instead of re-panicking so one real failure is not
    /// reported as a cascade of `PoisonError`s in every sibling test.
    pub(crate) fn lock_test_env() -> std::sync::MutexGuard<'static, ()> {
        crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Run `test` with `OXAGENT_WORKTREES_ROOT` pointed at a throwaway dir,
    /// serialized by the crate-wide `TEST_ENV_LOCK` so the two modules that
    /// manipulate that process-global env var cannot race. The env var is
    /// restored (or removed) afterwards.
    #[allow(clippy::await_holding_lock)]
    pub(crate) async fn with_temp_data_dir<F, Fut>(test: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future,
    {
        let _guard = lock_test_env();
        let tmp = tempfile::TempDir::new().unwrap();
        let prev = std::env::var_os("OXAGENT_WORKTREES_ROOT");
        std::env::set_var("OXAGENT_WORKTREES_ROOT", tmp.path());
        test().await;
        match prev {
            Some(v) => std::env::set_var("OXAGENT_WORKTREES_ROOT", v),
            None => std::env::remove_var("OXAGENT_WORKTREES_ROOT"),
        }
    }

    /// Init a throwaway git repo with one commit. This body was spelled out
    /// byte-identically in six test modules; one copy means a change to the
    /// fixture repo's shape lands in one place instead of six.
    pub(crate) fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(p)
            .output()
            .unwrap();
        for (k, v) in [
            ("user.email", "t@t"),
            ("user.name", "t"),
            ("commit.gpgsign", "false"),
            // A test-created repo inherits the machine's global
            // `core.autocrlf=true` on Windows, which checks committed
            // `hello\n` back out as `hello\r\n`. Pin it off so fixture
            // contents are byte-identical on every platform.
            ("core.autocrlf", "false"),
        ] {
            std::process::Command::new("git")
                .args(["config", k, v])
                .current_dir(p)
                .output()
                .unwrap();
        }
        std::fs::write(p.join("README.md"), "hello\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(p)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(p)
            .output()
            .unwrap();
        dir
    }
}

/// Resolve `<data_dir>/oxagent/worktrees/` once. Falls back to the platform's
/// temp dir if `dirs::data_dir()` returns `None` (rare; happens on platforms
/// without a conventional data dir), so worktree creation degrades rather than
/// panics.
///
/// Honors the `OXAGENT_WORKTREES_ROOT` env var if set — used by tests to keep
/// worktrees out of the real data dir.
pub fn worktrees_root() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("OXAGENT_WORKTREES_ROOT") {
        return PathBuf::from(override_dir);
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("oxagent")
        .join("worktrees")
}

/// Sanitize a run id into a single path-safe component. Mirrors
/// `safe_component` in `crates/benchmarks/src/workspace_isolation.rs` so run
/// ids round-trip consistently across the benchmark and swarm paths.
pub fn safe_component(run_id: &str) -> String {
    let cleaned: String = run_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Initialize an empty project directory as a Git repository with a baseline
/// commit. Returns `false` without changing the directory when it already
/// contains anything.
///
/// OxAgent-created project folders start empty, while swarm isolation requires
/// a valid `HEAD` for detached worktrees. The commit identity and signing
/// override are command-local, so this never changes the user's Git config.
pub async fn initialize_empty_repository(project_root: &Path) -> Result<bool> {
    let mut entries = tokio::fs::read_dir(project_root).await.map_err(|error| {
        Error::Tool(format!(
            "failed to inspect project directory {}: {error}",
            project_root.display()
        ))
    })?;
    if entries
        .next_entry()
        .await
        .map_err(|error| {
            Error::Tool(format!(
                "failed to inspect project directory {}: {error}",
                project_root.display()
            ))
        })?
        .is_some()
    {
        return Ok(false);
    }

    run_git(project_root, &["init", "--quiet"]).await?;
    if let Err(error) = run_git(
        project_root,
        &[
            "-c",
            "user.name=OxAgent",
            "-c",
            "user.email=project@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Initialize OxAgent project",
        ],
    )
    .await
    {
        let _ = tokio::fs::remove_dir_all(project_root.join(".git")).await;
        return Err(error);
    }
    Ok(true)
}

/// Ensure `project_root` is a Git repository with a baseline commit so swarm
/// isolation (detached worktrees) can branch from it.
///
/// Unlike [`initialize_empty_repository`], this also handles a **non-empty**
/// directory: an existing tree (a project folder the operator bound a session
/// to, or a workspace that already has files) gets `git init` plus a baseline
/// commit of its current contents (`git add -A`, which respects `.gitignore`
/// — ignored artifacts like `target/` are not committed). A directory that is
/// already a repository is left completely untouched. The commit identity and
/// signing overrides are command-local, so this never changes the user's Git
/// config (same isolation as [`initialize_empty_repository`]).
///
/// This mutates the workspace (creates `.git`, commits the current tree), so
/// it is exposed through **operator-initiated surfaces only** (the gateway
/// route / CLI), never as an agent tool. On failure the `.git` directory is
/// rolled back so a half-initialized repo is never left behind.
///
/// Returns `Ok(true)` when a repository was initialized, `Ok(false)` when the
/// directory already was one (nothing changed).
pub async fn ensure_repository(project_root: &Path) -> Result<bool> {
    if project_root.join(".git").exists() {
        // A pre-existing repo can still be commitless — a bare `git init`
        // with nothing staged yet. Swarm worktree isolation branches from
        // HEAD, so the missing baseline would fail a child mid-wave with a
        // raw `rev-parse HEAD` error (e2e audit F-E2E-7); make the baseline
        // here instead, capturing whatever the workspace already holds.
        if !repo_has_commits(project_root).await? {
            stage_and_commit_baseline(project_root)
                .await
                .map_err(|error| {
                    Error::Tool(format!(
                        "workspace {} is a git repository with no commits and the \
                     baseline commit failed: {error}",
                        project_root.display()
                    ))
                })?;
        }
        return Ok(false);
    }
    run_git(project_root, &["init", "--quiet"]).await?;
    if let Err(error) = stage_and_commit_baseline(project_root).await {
        let _ = tokio::fs::remove_dir_all(project_root.join(".git")).await;
        return Err(error);
    }
    Ok(true)
}

/// Whether the repository at `project_root` has at least one commit —
/// `git rev-parse HEAD` fails on a commitless repo (a bare `git init`).
async fn repo_has_commits(project_root: &Path) -> Result<bool> {
    let out = run_git_raw(project_root, &["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
    Ok(out.status.success())
}

/// Stage the whole workspace and create the baseline commit the isolation
/// machinery branches from. `--allow-empty` keeps a truly empty workspace
/// valid.
async fn stage_and_commit_baseline(project_root: &Path) -> Result<()> {
    if let Err(error) = run_git(project_root, &["add", "-A"]).await {
        return Err(Error::Tool(format!(
            "failed to stage workspace {} for the baseline commit: {error}",
            project_root.display()
        )));
    }
    if let Err(error) = run_git(
        project_root,
        &[
            "-c",
            "user.name=OxAgent",
            "-c",
            "user.email=project@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Initialize OxAgent workspace",
        ],
    )
    .await
    {
        return Err(Error::Tool(format!(
            "failed to create the baseline commit in {}: {error}",
            project_root.display()
        )));
    }
    Ok(())
}

/// Marker line identifying OxAgent's block inside a repo's `.git/info/exclude`.
const LOCAL_EXCLUDE_MARKER: &str = "# oxagent runtime state (checkpoints, spool, project memory)";

/// Best-effort append of `.oxagent/` to the attached repo's local-only
/// `.git/info/exclude` so runtime state never surfaces in `git status`.
///
/// Why `info/exclude` and not `.gitignore`: `.gitignore` is a tracked file —
/// editing it the moment a session attaches would dirty the tree (blocking
/// every later swarm child apply on the clean-tree guard) and the hunk would
/// ride along in the user's next commit. `info/exclude` is git's designated
/// local ignore slot: never committed, never rendered in status/diffs, applies
/// only to untracked files (harmless even if someone deliberately tracks
/// `.oxagent/`), and matches the machine-local lifetime of the state itself.
///
/// Non-destructive by construction: append-only, and a no-op when any line
/// already ignores `.oxagent/` (ours or hand-written). The repo is found by
/// walking up from `workspace`; a `.git` that is a regular file (linked
/// worktree / submodule pointer) is skipped — its exclude lives in the owning
/// repo's common dir, which is out of scope here. IO failures log at `warn!`
/// and never surface: attaching must not fail over ignore hygiene.
///
/// Returns `true` when a line was appended, `false` on every no-op/skip.
pub fn ensure_local_oxagent_exclude(workspace: &Path) -> bool {
    let Some(repo_root) = workspace.ancestors().find(|dir| dir.join(".git").exists()) else {
        return false;
    };
    let git_dir = repo_root.join(".git");
    if !git_dir.is_dir() {
        tracing::debug!(
            workspace = %workspace.display(),
            "skipping the local .oxagent exclude: .git is a file (worktree/submodule)"
        );
        return false;
    }
    let exclude = git_dir.join("info").join("exclude");
    let mut content = std::fs::read_to_string(&exclude).unwrap_or_default();
    if content.contains(LOCAL_EXCLUDE_MARKER)
        || content
            .lines()
            .any(|line| matches!(line.trim(), ".oxagent" | ".oxagent/"))
    {
        return false;
    }
    if !content.is_empty() {
        if !content.ends_with('\n') {
            content.push('\n');
        }
        content.push('\n');
    }
    content.push_str(LOCAL_EXCLUDE_MARKER);
    content.push('\n');
    content.push_str(".oxagent/\n");
    if let Err(error) = std::fs::create_dir_all(git_dir.join("info")) {
        tracing::warn!(
            exclude = %exclude.display(),
            ?error,
            "failed to create .git/info for the local .oxagent exclude"
        );
        return false;
    }
    if let Err(error) = std::fs::write(&exclude, content) {
        tracing::warn!(
            exclude = %exclude.display(),
            ?error,
            "failed to append the local .oxagent exclude"
        );
        return false;
    }
    true
}

/// Age floor for a run dir that carries no ownership lock (a dir written by a
/// binary that predates the lock, or one whose lock file was removed out of
/// band). Such a dir is treated as an orphan only once it has been untouched
/// this long — long enough that no live child of a normal run can still own it.
pub const MIN_ORPHAN_WORKTREE_AGE: Duration = Duration::from_secs(60 * 60);

/// Remove worktree run dirs under `root` whose names start with `prefix`.
///
/// Startup cleanup for crashed runs: a run that died mid-wave leaves its child
/// worktrees on disk (the dispose step never ran), and this sweeps them so they
/// don't accumulate. Swarm worktrees are not disposable just because a new
/// process booted, though: the same data dir is shared by every OxAgent process
/// on the machine, so each entry is gated on the ownership lock a live worktree
/// holds ([`worktree::OWNER_LOCK_FILE`]):
///
/// - lock held by another process → that run is alive, skip the dir;
/// - lock acquirable → its owner exited, the dir is a genuine orphan, remove it;
/// - no lock file → a pre-lock dir, removed only past `min_age`.
///
/// `root` and `min_age` are explicit (typically [`worktrees_root`] and
/// [`MIN_ORPHAN_WORKTREE_AGE`]) so a caller can point the sweep at a temp dir —
/// a test must never learn the hard way that the default root holds a running
/// wave's worktrees. Each removed entry is logged. Returns the count removed.
/// Best-effort: a dir that can't be removed (permissions, a file handle held by
/// another process) is skipped with a `warn!` rather than failing the sweep.
pub fn prune_worktrees_by_prefix(root: &Path, prefix: &str, min_age: Duration) -> usize {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // No worktrees dir yet — nothing to prune. Common on a fresh install.
            return 0;
        }
        Err(error) => {
            tracing::warn!(
                worktrees_root = %root.display(),
                ?error,
                "failed to read worktrees dir for prune; skipping"
            );
            return 0;
        }
    };
    let mut removed = 0usize;
    let mut source_repos: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(prefix) {
            continue;
        }
        let path = entry.path();
        if !is_orphaned_run_dir(&path, min_age) {
            tracing::info!(
                worktree = %path.display(),
                "startup sweep skipped a run dir that is still owned"
            );
            continue;
        }
        // read each orphan's `.git` file before deleting it to
        // learn which source repo owns the worktree. A worktree's `.git` is a
        // regular file (not a dir) whose contents look like
        // `gitdir: /path/to/source/.git/worktrees/<name>`. The source repo is
        // reconciled after the delete so a crashed worker leaves no permanent
        // cruft under `.git/worktrees/` in the user's repo.
        let source_repo = read_worktree_source_repo(&path.join("worktree").join(".git"));
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                removed += 1;
                if let Some(repo) = source_repo {
                    source_repos.insert(repo);
                }
                tracing::info!(
                    worktree = %path.display(),
                    "pruned orphaned worktree on startup"
                );
            }
            Err(error) => {
                tracing::warn!(
                    worktree = %path.display(),
                    ?error,
                    "failed to remove orphaned worktree; leaving it in place"
                );
            }
        }
    }
    // After the working dirs are gone, reconcile git-internal admin entries in
    // every affected source repo so `git worktree list` / `worktree add` don't
    // trip over dead entries.
    for repo in &source_repos {
        prune_worktree_admin_entries(repo);
    }
    removed
}

/// Whether a run dir under the worktrees root is safe to delete: its owner is
/// gone. A live owner is one that still holds the dir's ownership lock — the
/// same exclusive lock [`worktree::Worktree`] takes when it creates the dir, and
/// the OS releases it when the owning process exits however it exits.
///
/// A dir that carries no lock file (pre-lock binary, or the file was removed out
/// of band) is judged by age instead; one whose lock can't be opened or probed
/// at all is left alone rather than deleted blind.
fn is_orphaned_run_dir(dir: &Path, min_age: Duration) -> bool {
    let lock_path = dir.join(worktree::OWNER_LOCK_FILE);
    let lock_file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return untouched_for_at_least(dir, min_age);
        }
        Err(error) => {
            tracing::warn!(
                worktree = %dir.display(),
                ?error,
                "cannot open worktree ownership lock; leaving the run dir in place"
            );
            return false;
        }
    };
    match lock_file.try_lock() {
        // Nobody owns it: the run is over, the lock is all that is left.
        Ok(()) => true,
        // Held by a live process — a wave still running in this or another
        // OxAgent process. Never a prune candidate.
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(std::fs::TryLockError::Error(error)) => {
            tracing::warn!(
                worktree = %dir.display(),
                ?error,
                "cannot probe worktree ownership lock; leaving the run dir in place"
            );
            false
        }
    }
}

/// Whether `dir`'s last modification is at least `min_age` old. An unreadable
/// timestamp reads as "not old enough" — the sweep never deletes blind.
fn untouched_for_at_least(dir: &Path, min_age: Duration) -> bool {
    let Ok(modified) = std::fs::metadata(dir).and_then(|meta| meta.modified()) else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age >= min_age,
        // A modification stamp in the future: the clock moved, not the dir.
        Err(_) => false,
    }
}

/// Parse a worktree's `.git` file to recover the source repo that owns it. The
/// file contains a single `gitdir: <absolute path>` line pointing at
/// `<source_repo>/.git/worktrees/<name>`; walking up four components and
/// appending `..` twice yields the source repo's `.git` dir, then the repo
/// itself. Returns `None` for a malformed/missing file (the caller skips the
/// admin prune for that orphan — best-effort).
fn read_worktree_source_repo(dot_git: &Path) -> Option<PathBuf> {
    let contents = std::fs::read_to_string(dot_git).ok()?;
    let line = contents.lines().next()?;
    let rest = line.strip_prefix("gitdir:")?.trim();
    let admin_dir = PathBuf::from(rest);
    // admin_dir = <source_repo>/.git/worktrees/<name>
    // .parent() -> worktrees/, .parent() -> .git/, .parent() -> source_repo
    admin_dir
        .parent()?
        .parent()?
        .parent()
        .map(|p| p.to_path_buf())
}

/// Run `git worktree prune` on `repo`, deleting stale admin entries under
/// `.git/worktrees/` whose working dirs are gone. The
/// [`prune_worktrees_by_prefix`] sweep removes the orphaned working dirs from
/// the central worktrees root; this complements it by reconciling the source
/// repo's git-internal metadata so `git worktree list` and future `worktree
/// add` calls don't trip over dead entries left by a crashed worker.
///
/// Best-effort: a prune failure is logged at `warn!` and returns `false`, never
/// surfaced — recovery must not abort the gateway startup over a git-metadata
/// cleanup. Returns `true` if git reported success.
pub fn prune_worktree_admin_entries(repo: &Path) -> bool {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "prune", "--verbose"])
        .output();
    match out {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
            tracing::warn!(
                repo = %repo.display(),
                stderr,
                "git worktree prune failed; stale admin entries may remain"
            );
            false
        }
        Err(e) => {
            tracing::warn!(
                repo = %repo.display(),
                error = %e,
                "git worktree prune failed to spawn; stale admin entries may remain"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;

    #[test]
    fn safe_component_strips_unsafe_chars() {
        assert_eq!(safe_component("run_123"), "run_123");
        assert_eq!(safe_component("run/with/slashes"), "run-with-slashes");
        assert_eq!(safe_component("../etc"), "etc");
        assert_eq!(safe_component("---"), "session");
        assert_eq!(safe_component(""), "session");
    }

    #[test]
    fn local_exclude_is_idempotent_and_preserves_existing_content() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git/info")).unwrap();
        // Existing content without a trailing newline — the append must
        // repair the line ending, never glue onto the last rule.
        std::fs::write(repo.path().join(".git/info/exclude"), "*.local").unwrap();

        assert!(ensure_local_oxagent_exclude(repo.path()));
        let exclude = repo.path().join(".git/info/exclude");
        let content = std::fs::read_to_string(&exclude).unwrap();
        assert!(
            content.starts_with("*.local\n"),
            "existing content preserved with the newline repaired: {content}"
        );
        assert!(content.lines().any(|l| l.trim() == ".oxagent/"));

        assert!(!ensure_local_oxagent_exclude(repo.path()));
        assert_eq!(
            std::fs::read_to_string(&exclude).unwrap(),
            content,
            "a repeat call must not append a second block"
        );
    }

    #[test]
    fn local_exclude_respects_a_hand_written_pattern() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git/info")).unwrap();
        std::fs::write(repo.path().join(".git/info/exclude"), ".oxagent/\n").unwrap();

        assert!(!ensure_local_oxagent_exclude(repo.path()));
        assert_eq!(
            std::fs::read_to_string(repo.path().join(".git/info/exclude")).unwrap(),
            ".oxagent/\n",
            "an existing hand-written ignore must be left byte-identical"
        );
    }

    #[test]
    fn local_exclude_is_a_no_op_outside_a_repo_and_skips_git_file_pointers() {
        let plain = tempfile::tempdir().unwrap();
        assert!(!ensure_local_oxagent_exclude(plain.path()));

        // A `.git` regular file (linked worktree / submodule pointer) has its
        // exclude in the owning repo's common dir — out of scope, skipped.
        let pointed = tempfile::tempdir().unwrap();
        let pointer = "gitdir: /elsewhere/.git/worktrees/x\n";
        std::fs::write(pointed.path().join(".git"), pointer).unwrap();
        assert!(!ensure_local_oxagent_exclude(pointed.path()));
        assert_eq!(
            std::fs::read_to_string(pointed.path().join(".git")).unwrap(),
            pointer
        );
    }

    #[test]
    fn local_exclude_covers_a_nested_workspace_and_git_honors_it() {
        let repo = init_repo();
        let nested = repo.path().join("apps/deep");
        std::fs::create_dir_all(&nested).unwrap();

        assert!(ensure_local_oxagent_exclude(&nested));
        // Real git now ignores runtime state dropped into the workspace —
        // discovery found the repo root above `nested`, and check-ignore
        // proves the pattern is live, not just present in the file.
        std::fs::create_dir_all(nested.join(".oxagent/spool")).unwrap();
        std::fs::write(nested.join(".oxagent/spool/fat.txt"), "x").unwrap();
        let out = std::process::Command::new("git")
            .args(["check-ignore", "-q", ".oxagent/spool/fat.txt"])
            .current_dir(&nested)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git must honor the appended local exclude"
        );
    }

    #[tokio::test]
    async fn empty_project_is_initialized_with_a_head_commit() {
        let project = tempfile::tempdir().unwrap();

        assert!(initialize_empty_repository(project.path()).await.unwrap());
        assert!(project.path().join(".git").is_dir());
        assert!(!current_head(project.path()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn nonempty_project_is_left_unchanged() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("README.md"), "existing").unwrap();

        assert!(!initialize_empty_repository(project.path()).await.unwrap());
        assert!(!project.path().join(".git").exists());
    }

    #[tokio::test]
    async fn ensure_repository_initializes_an_empty_dir() {
        let project = tempfile::tempdir().unwrap();

        assert!(ensure_repository(project.path()).await.unwrap());
        assert!(project.path().join(".git").is_dir());
        assert!(!current_head(project.path()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn ensure_repository_baselines_a_commitless_repo() {
        // e2e audit F-E2E-7: a bare `git init` (no commits) passed the old
        // `.git`-exists early-out and died mid-swarm in `rev-parse HEAD`.
        // The baseline commit must be made here instead, capturing the
        // workspace's existing files so worktrees see them.
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("sketch.txt"), "idea\n").unwrap();
        run_git(project.path(), &["init", "--quiet"]).await.unwrap();
        assert!(current_head(project.path()).await.is_err());

        let initialized = ensure_repository(project.path()).await.unwrap();
        assert!(
            !initialized,
            "the repo already existed — nothing was initialized"
        );
        assert!(
            !current_head(project.path()).await.unwrap().is_empty(),
            "a commitless repo must gain a baseline commit"
        );
        let tracked = run_git(project.path(), &["ls-files"]).await.unwrap();
        assert!(
            tracked.contains("sketch.txt"),
            "pre-existing files must be in the baseline so worktrees see them"
        );
    }

    #[tokio::test]
    async fn ensure_repository_leaves_existing_history_untouched() {
        let project = tempfile::tempdir().unwrap();
        run_git(project.path(), &["init", "--quiet"]).await.unwrap();
        ensure_repository(project.path()).await.unwrap();
        let before = current_head(project.path()).await.unwrap();

        std::fs::write(project.path().join("later.txt"), "x\n").unwrap();
        let again = ensure_repository(project.path()).await.unwrap();
        assert!(!again);
        assert_eq!(
            current_head(project.path()).await.unwrap(),
            before,
            "a repo with history must not gain another baseline commit"
        );
    }

    #[tokio::test]
    async fn ensure_repository_commits_an_existing_tree() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("README.md"), "existing content").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.py"), "print('hi')\n").unwrap();

        // Unlike initialize_empty_repository, a non-empty tree is bootstrap-able.
        assert!(ensure_repository(project.path()).await.unwrap());
        assert!(!current_head(project.path()).await.unwrap().is_empty());
        assert!(
            repo_is_clean(project.path()).await.unwrap(),
            "the baseline commit must include the existing files"
        );
    }

    #[tokio::test]
    async fn ensure_repository_respects_gitignore() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join(".gitignore"), "secret.txt\n").unwrap();
        std::fs::write(project.path().join("secret.txt"), "do not commit").unwrap();
        std::fs::write(project.path().join("kept.txt"), "commit me").unwrap();

        assert!(ensure_repository(project.path()).await.unwrap());
        // The ignored file stays untracked — it is not in the baseline commit.
        let tracked = run_git(project.path(), &["ls-files"]).await.unwrap();
        assert!(tracked.contains("kept.txt"), "tracked files: {tracked}");
        assert!(
            !tracked.contains("secret.txt"),
            "ignored files must not be committed: {tracked}"
        );
    }

    #[tokio::test]
    async fn ensure_repository_leaves_an_existing_repo_untouched() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("file.txt"), "v1").unwrap();
        assert!(ensure_repository(project.path()).await.unwrap());
        let head_before = current_head(project.path()).await.unwrap();

        assert!(!ensure_repository(project.path()).await.unwrap());
        assert_eq!(
            current_head(project.path()).await.unwrap(),
            head_before,
            "a second bootstrap must not rewrite history"
        );
    }

    #[test]
    fn prune_worktrees_removes_only_matching_prefix() {
        // Use an explicit root so the test doesn't race other tests on the
        // shared OXAGENT_WORKTREES_ROOT env var.
        let tmp = tempfile::TempDir::new().unwrap();

        // Three worktree dirs: two swarm orphans and one unrelated.
        std::fs::create_dir_all(tmp.path().join("swarm-deadbeef").join("worktree")).unwrap();
        std::fs::create_dir_all(tmp.path().join("swarm-cafebabe").join("worktree")).unwrap();
        std::fs::create_dir_all(tmp.path().join("benchmark-1234").join("worktree")).unwrap();

        let removed = prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::ZERO);
        assert_eq!(removed, 2);

        // The benchmark dir survives.
        assert!(tmp.path().join("benchmark-1234").exists());
        // Both swarm dirs are gone.
        assert!(!tmp.path().join("swarm-deadbeef").exists());
        assert!(!tmp.path().join("swarm-cafebabe").exists());
    }

    /// A run dir whose owner still holds the lock is a running child, not an
    /// orphan, however fresh or old it is.
    #[test]
    fn prune_worktrees_skips_a_run_dir_a_live_owner_holds() {
        let tmp = tempfile::TempDir::new().unwrap();
        let live = tmp.path().join("swarm-live").join("worktree");
        std::fs::create_dir_all(&live).unwrap();
        let holder = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(
                tmp.path()
                    .join("swarm-live")
                    .join(worktree::OWNER_LOCK_FILE),
            )
            .unwrap();
        holder.try_lock().unwrap();

        let removed = prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::ZERO);

        assert_eq!(removed, 0, "a dir a live owner holds is never swept");
        assert!(
            live.exists(),
            "the live child's checkout must survive the sweep"
        );
    }

    /// The other half of the same rule: once the owning process is gone, its
    /// lock closes with it and the dir becomes a prune candidate again.
    #[test]
    fn prune_worktrees_reclaims_a_run_dir_once_its_owner_exits() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("swarm-crashed");
        std::fs::create_dir_all(dir.join("worktree")).unwrap();
        {
            let lock = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(dir.join(worktree::OWNER_LOCK_FILE))
                .unwrap();
            lock.try_lock().unwrap();
        }

        let removed = prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::ZERO);

        assert_eq!(removed, 1);
        assert!(!dir.exists(), "an unlocked run dir is an orphan");
    }

    /// A dir from a binary that predates the ownership lock cannot be probed, so
    /// only its age makes it a safe prune candidate.
    #[test]
    fn prune_worktrees_respects_the_age_floor_for_lockless_dirs() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("swarm-legacy");
        std::fs::create_dir_all(dir.join("worktree")).unwrap();

        assert_eq!(
            prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::from_secs(3_600)),
            0
        );
        assert!(
            dir.exists(),
            "a fresh lockless dir may belong to a live older binary"
        );

        assert_eq!(
            prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::ZERO),
            1
        );
        assert!(!dir.exists());
    }

    #[test]
    fn prune_worktrees_handles_missing_root() {
        // A nonexistent root is not an error — fresh install case.
        let tmp = tempfile::TempDir::new().unwrap();
        let missing = tmp.path().join("does-not-exist");
        assert_eq!(
            prune_worktrees_by_prefix(&missing, "swarm-", Duration::ZERO),
            0
        );
    }

    /// the startup sweep must also prune the
    /// source repo's stale `.git/worktrees/` admin entries — deleting the
    /// worktree dir alone leaves permanent git cruft in the user's repo.
    #[test]
    fn prune_worktrees_also_prunes_source_repo_admin_entries() {
        let _guard = crate::test_support::lock_test_env();
        let tmp = tempfile::TempDir::new().unwrap();
        let repo_dir = init_repo();
        let repo = repo_dir.path();
        let prev = std::env::var_os("OXAGENT_WORKTREES_ROOT");
        std::env::set_var("OXAGENT_WORKTREES_ROOT", tmp.path());

        // Create a real worktree with a raw `git worktree add` (bypassing the
        // `Worktree` guard, which would clean up on drop) to simulate a
        // pre-guard crash: both the worktree dir and its git admin entry
        // remain on disk for the startup sweep to reconcile.
        let run_dir = tmp.path().join("swarm-crashed");
        let wt_path = run_dir.join("worktree");
        std::fs::create_dir_all(&run_dir).unwrap();
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "add", "--detach"])
            .arg(&wt_path)
            .arg("HEAD")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let admin_dir = repo.join(".git").join("worktrees").join("worktree");
        assert!(admin_dir.exists(), "sanity: admin entry exists");

        let removed = prune_worktrees_by_prefix(tmp.path(), "swarm-", Duration::ZERO);
        assert_eq!(removed, 1);
        assert!(
            !wt_path.exists(),
            "worktree dir must be removed by the startup sweep"
        );
        assert!(
            !admin_dir.exists(),
            "stale git admin entry must be pruned from the source repo"
        );

        match prev {
            Some(v) => std::env::set_var("OXAGENT_WORKTREES_ROOT", v),
            None => std::env::remove_var("OXAGENT_WORKTREES_ROOT"),
        }
    }

    #[tokio::test]
    async fn repo_toplevel_resolves_inside_a_repo_and_is_none_outside() {
        let dir = init_repo();
        let nested = dir.path().join("crates/agent");
        std::fs::create_dir_all(&nested).unwrap();

        let top = repo_toplevel(&nested).await.expect("toplevel resolves");
        // The toplevel is the repo root — compare plain forms since git
        // returns the real path and the tempdir may sit behind a symlink.
        let canonical = crate::strip_verbatim_prefix(&std::fs::canonicalize(dir.path()).unwrap());
        assert_eq!(top, canonical);

        let plain = tempfile::tempdir().unwrap();
        assert!(
            repo_toplevel(plain.path()).await.is_none(),
            "a plain directory outside any repo has no toplevel"
        );
    }

    #[tokio::test]
    async fn clean_repo_is_reported_clean() {
        let dir = init_repo();
        let status = repo_status(dir.path()).await.unwrap();
        assert!(
            status.is_clean,
            "expected clean, got dirty files: {:?}",
            status.dirty_files
        );
        assert!(!status.head.is_empty());
        assert!(status.branch.is_some());
    }

    #[tokio::test]
    async fn dirty_repo_reports_dirty_files() {
        let dir = init_repo();
        std::fs::write(dir.path().join("untracked.txt"), "x").unwrap();
        std::fs::write(dir.path().join("README.md"), "changed\n").unwrap();

        let dirty = dirty_files(dir.path()).await.unwrap();
        assert!(
            dirty.iter().any(|f| f == "untracked.txt"),
            "missing untracked: {dirty:?}"
        );
        assert!(
            dirty.iter().any(|f| f == "README.md"),
            "missing modified: {dirty:?}"
        );

        assert!(!repo_is_clean(dir.path()).await.unwrap());
    }

    /// The F-31 regression: a hung `git` must be bounded and killed, never
    /// block the turn forever. A fake `git` on PATH that sleeps 5s proves the
    /// 1s bound fires (and returns quickly) instead of waiting the sleep out.
    /// Unix-only: the fixture is a `#!/bin/sh` script, which Windows PATH
    /// resolution ignores entirely (it would find the real `git.exe`).
    #[tokio::test]
    #[cfg(unix)]
    async fn hung_git_times_out_and_is_killed() {
        let dir = tempfile::TempDir::new().unwrap();
        // Fake `git` that hangs for 5s, then a real exit.
        let fake_bin = dir.path().join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        std::fs::write(fake_bin.join("git"), "#!/bin/sh\nsleep 5\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(fake_bin.join("git"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }

        // The fake reaches the child through its own PATH only. Setting this
        // process's PATH instead would redirect every concurrent test that
        // spawns git — a process-global mutation no in-crate lock can make
        // safe for readers that take no lock.
        let child_path = std::env::join_paths(std::iter::once(fake_bin).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let env = [("PATH", child_path)];

        let started = std::time::Instant::now();
        let result = tokio_git_with_timeout(
            dir.path(),
            &["status"],
            std::time::Duration::from_secs(1),
            &env,
            None,
        )
        .await;
        let elapsed = started.elapsed();

        assert!(
            result.is_err(),
            "a hung git must time out, not hang the caller"
        );
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("timed out after 1s"), "got: {msg}");
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "the bound must fire near 1s, not wait out the 5s sleep (took {elapsed:?})"
        );
    }

    /// The environment is process-global, so a test that puts a fake `git` on
    /// `PATH` to steer one call redirects *every* concurrent caller in this
    /// process — including tests that take no lock and cannot be made safe by
    /// one. That is exactly how `repo_toplevel_resolves_inside_a_repo_and_is_none_outside`
    /// failed once under the full parallel gate: it resolved the hanging fake,
    /// whose stdout is empty, and panicked on the `None`.
    ///
    /// So the env reaches the child and only the child. This pins both halves
    /// of that contract: the override is visible to the spawned process, and
    /// this process's own environment is unchanged afterwards.
    #[tokio::test]
    #[cfg(unix)]
    async fn env_overrides_reach_the_child_and_not_this_process() {
        const MARKER: &str = "OXMARK_GIT_CHILD_ENV_PROBE";
        let dir = tempfile::TempDir::new().unwrap();
        let fake_bin = dir.path().join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        std::fs::write(
            fake_bin.join("git"),
            "#!/bin/sh\nprintf '%s' \"$OXMARK_GIT_CHILD_ENV_PROBE\"\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(fake_bin.join("git"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let child_path = std::env::join_paths(std::iter::once(fake_bin).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let env = [
            ("PATH", child_path),
            (MARKER, std::ffi::OsString::from("seen-by-child")),
        ];

        let output = tokio_git_with_timeout(
            dir.path(),
            &["rev-parse", "--show-toplevel"],
            std::time::Duration::from_secs(10),
            &env,
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "seen-by-child",
            "the child must see the override"
        );
        assert!(
            std::env::var_os(MARKER).is_none(),
            "{MARKER} leaked into this process's environment"
        );
    }
}
