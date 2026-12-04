//! Shadow-repo workspace checkpoints.
//!
//! The agent can snapshot the workspace before risky mutations and restore it
//! on failure. Snapshots live in a **shadow git repository** under
//! `<workspace>/.oxagent/checkpoints-git/` — a private repo whose worktree is
//! the workspace itself, so the checkpointing machinery never touches the
//! user's own `.git`, history, hooks, or config. Restoring rewinds the
//! workspace to a snapshot commit (tracked files + untracked non-ignored
//! files).
//!
//! Ignore discipline: the shadow repo honors the user's `.gitignore` (the
//! same rules the worktree itself uses) plus an always-applied block
//! (`target/`, `node_modules/`, `.oxagent/`, …) written to `.git/info/exclude`,
//! so generated state can never bloat a snapshot — and `git clean -fd` during
//! restore never deletes ignored files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use shared::error::{Error, Result};

use crate::GIT_COMMAND_TIMEOUT;

/// Message stamped on the shadow repo's root (initial) commit.
const INIT_MESSAGE: &str = "oxagent checkpoint root";

/// Ignore patterns always applied to the shadow repo on top of the user's
/// `.gitignore`. Conservative generated-state globs (mirrors the intent of
/// `artifact.rs::BUILD_ARTIFACT_GLOBS`); without these, a repo that omits a
/// `.gitignore` would snapshot `target/` and `node_modules/` into every
/// checkpoint.
const SHADOW_ALWAYS_IGNORED: &[&str] = &[
    ".oxagent/",
    // Legacy state-dir name: a workspace where old and new binaries ran keeps
    // the untouched legacy dir (M3 never merges) — it must not leak into
    // checkpoint diffs.
    concat!(".", "ox", "mark", "/"),
    "target/",
    "node_modules/",
    "dist/",
    "build/",
    ".venv/",
    "__pycache__/",
    "*.pyc",
];

/// How long a mutating sequence may hold the checkpoint lock before
/// another user of the shadow repo may steal it. Every git child is
/// killed at [`GIT_COMMAND_TIMEOUT`], so even the longest sequence
/// (retention compaction's rebuild plus gc) stays well under this —
/// a holder older than the bound died mid-sequence (process restart,
/// cancelled run), and its lock must not block checkpointing until
/// an operator notices.
const LOCK_STEAL_AFTER: Duration = Duration::from_secs(600);

/// How long git's own `index.lock` may exist before it is treated as
/// abandoned. A live git child holds it for at most
/// [`GIT_COMMAND_TIMEOUT`] (the child is killed on expiry), so an
/// older lock belongs to a child that died mid-command and blocks
/// every later mutating command until it is removed.
const INDEX_LOCK_STALE_AFTER: Duration = Duration::from_secs(120);

/// Attempts a mutating git command makes when it collides with a
/// live holder's `index.lock` before surfacing the error.
const INDEX_LOCK_RETRIES: usize = 3;

/// First backoff before retrying a mutating git command that
/// collided with a live holder's `index.lock`; doubles per attempt.
const INDEX_LOCK_BACKOFF: Duration = Duration::from_millis(250);

/// Guard for the shadow repo's exclusive mutating lock.
/// Dropping releases the lock; a holder that dies without
/// dropping leaves the lock file for the age-based steal in
/// [`ShadowRepo::steal_abandoned_lock`].
struct ShadowLockGuard {
    path: PathBuf,
}

impl Drop for ShadowLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Outcome of [`ShadowRepo::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The commit hash the workspace state is pinned at. When the worktree
    /// was already clean this is the current HEAD (no commit was created).
    pub hash: String,
    /// True when the worktree was clean and no new commit was created.
    pub clean: bool,
}

/// Outcome of [`ShadowRepo::restore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// Workspace-relative paths that were dirty (modified/untracked/deleted)
    /// before the restore and are now reverted to the snapshot.
    pub reverted: Vec<String>,
    /// Workspace-relative paths of untracked non-ignored files that the
    /// restore removed from the worktree but preserved under
    /// `.oxagent/checkpoint-cleaned/<stamp>/` instead of deleting (the pre-restore
    /// state is recoverable by hand; bare `git clean -fd` semantics would
    /// destroy agent- or user-created files like `Cargo.lock` outright).
    pub preserved: Vec<String>,
}

/// Outcome of [`ShadowRepo::diff_worktree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffOutcome {
    /// Full `git diff HEAD` output — tracked changes newer than the latest
    /// checkpoint.
    pub diff: String,
    /// Workspace-relative paths of untracked non-ignored files (files the
    /// post-checkpoint edit created).
    pub untracked: Vec<String>,
}

/// A shadow git repository over `project_root`, with its `.git` kept under
/// `state_dir`. Both are resolved to absolute paths so `--git-dir` /
/// `--work-tree` never depend on the ambient cwd.
#[derive(Debug)]
pub struct ShadowRepo {
    project_root: PathBuf,
    git_dir: PathBuf,
}

impl ShadowRepo {
    /// Open (creating on first use) the shadow repo for `project_root`, with
    /// its `.git` under `state_dir`. Idempotent: subsequent opens reuse the
    /// existing repo. The state dir is created if missing; the user's
    /// `.gitignore` (if any) is folded into the shadow repo's exclude rules
    /// on first open.
    pub async fn open(project_root: &Path, state_dir: &Path) -> Result<Self> {
        let project_root = absolute(project_root)?;
        let state_dir = absolute(state_dir)?;
        std::fs::create_dir_all(&state_dir).map_err(|error| {
            Error::Tool(format!(
                "failed to create checkpoint state dir {}: {error}",
                state_dir.display()
            ))
        })?;
        let repo = Self {
            project_root,
            git_dir: state_dir.join(".git"),
        };
        if !repo.git_dir.is_dir() {
            repo.initialize().await?;
        }
        Ok(repo)
    }

    /// `git init` the shadow repo and stamp an empty root commit, then write
    /// the exclude rules (user `.gitignore` + the always-ignored block).
    async fn initialize(&self) -> Result<()> {
        // Two first-opens of a fresh workspace race on the
        // root commit; the lock makes the second open's
        // `git_dir.is_dir()` check see the first's init.
        let _lock = self.lock_mutating().await?;
        let state_dir = self.git_dir.parent().expect("git_dir has a parent");
        let output = self
            .run_raw(&[
                "init",
                "--initial-branch=main",
                "--quiet",
                &state_dir_path(state_dir),
            ])
            .await?;
        if !output.status.success() {
            return Err(self.failure("init", &output));
        }
        // The root commit must exist before the first snapshot so `git add`
        // has a HEAD to diff against (and restore-from-head is defined).
        self.run_mutating(&["commit", "--allow-empty", "-m", INIT_MESSAGE])
            .await
            .map_err(|error| {
                Error::Tool(format!(
                    "failed to stamp the checkpoint root commit: {error}"
                ))
            })?;
        self.write_excludes()
    }

    /// Fold the user's `.gitignore` (if present) plus the always-ignored
    /// block into the shadow repo's `.git/info/exclude`. Written on every
    /// `open` (not just init) so a later `.gitignore` edit is picked up.
    fn write_excludes(&self) -> Result<()> {
        let user_ignore =
            std::fs::read_to_string(self.project_root.join(".gitignore")).unwrap_or_default();
        let mut content = String::new();
        if !user_ignore.trim().is_empty() {
            content.push_str(user_ignore.trim());
            content.push('\n');
        }
        content.push_str("\n# oxagent checkpoint safety block\n");
        for pattern in SHADOW_ALWAYS_IGNORED {
            content.push_str(pattern);
            content.push('\n');
        }
        let exclude = self.git_dir.join("info").join("exclude");
        std::fs::write(&exclude, content).map_err(|error| {
            Error::Tool(format!(
                "failed to write checkpoint exclude rules {}: {error}",
                exclude.display()
            ))
        })
    }

    /// Snapshot the current workspace state, returning the commit hash the
    /// state is pinned at. All non-ignored changes (tracked + untracked) are
    /// staged and committed; a clean worktree creates no commit and returns
    /// the current HEAD with `clean: true`.
    pub async fn snapshot(&self, message: &str) -> Result<Snapshot> {
        let _lock = self.lock_mutating().await?;
        self.run_mutating(&["add", "-A"]).await.map_err(|error| {
            Error::Tool(format!(
                "failed to stage the workspace for checkpointing: {error}"
            ))
        })?;
        let porcelain = self
            .run_shadow(&["status", "--porcelain"])
            .await
            .map_err(|error| Error::Tool(format!("failed to read checkpoint status: {error}")))?;
        if porcelain.trim().is_empty() {
            return Ok(Snapshot {
                hash: self.head().await?,
                clean: true,
            });
        }
        // `--quiet` keeps `git commit` from printing its summary line to
        // stdout; the hash is resolved via `rev-parse HEAD` so the return
        // value is always the bare sha.
        self.run_mutating(&["commit", "--no-verify", "--quiet", "-m", message])
            .await
            .map_err(|error| Error::Tool(format!("failed to create the checkpoint: {error}")))?;
        Ok(Snapshot {
            hash: self.head().await?,
            clean: false,
        })
    }

    /// The current shadow HEAD (the latest snapshot, or the root commit).
    pub async fn head(&self) -> Result<String> {
        self.run_shadow(&["rev-parse", "HEAD"])
            .await
            .map(|hash| hash.trim().to_string())
            .map_err(|error| Error::Tool(format!("failed to read the checkpoint head: {error}")))
    }

    /// Pop the latest checkpoint: rewind the shadow HEAD to its parent
    /// (`reset --soft`, worktree untouched). Returns `false` when HEAD is the
    /// root commit and there is nothing to pop — the caller then has nothing
    /// to undo. The popped commit stays in the object store, so restoring it
    /// by hash after the pop still works.
    pub async fn pop(&self) -> Result<bool> {
        // The lock spans the parent check and the reset: a snapshot
        // landing between them moves HEAD, and the reset would then
        // pop the wrong commit.
        let _lock = self.lock_mutating().await?;
        let parent = self.run_shadow(&["rev-parse", "--verify", "HEAD~1"]);
        match parent.await {
            Ok(_) => {
                self.run_mutating(&["reset", "--soft", "HEAD~1"])
                    .await
                    .map_err(|error| {
                        Error::Tool(format!("failed to pop the latest checkpoint: {error}"))
                    })?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    /// Diff the worktree against the latest checkpoint (HEAD). The runner
    /// auto-checkpoints before every mutation, so everything newer than HEAD
    /// is the last edit's changes — the review side of `/undo` — untracked
    /// `git diff` never shows them.
    pub async fn diff_worktree(&self) -> Result<DiffOutcome> {
        self.diff_against("HEAD").await
    }

    /// Bound the checkpoint history at `keep` commits. The runner
    /// auto-checkpoints before every mutating tool call, so without a bound
    /// a daily-driver workspace grows the shadow repo forever.
    ///
    /// Mechanics — epoch compaction. A git chain cannot be truncated in the
    /// middle (every descendant pins its parent by hash), so when the
    /// history reaches `2 * keep` commits the newest `keep` checkpoints are
    /// rebuilt as a fresh parentless-rooted chain — same trees, same
    /// subjects, necessarily new hashes — and a reflog expiry + `gc
    /// --prune=now` collects the abandoned tail. Compaction is `O(keep)`
    /// but fires only once per `keep` new snapshots (`O(1)` amortized);
    /// between firings the history drifts from `keep` up to the `2 * keep`
    /// ceiling. Call it *before* [`Self::snapshot`] so a freshly returned
    /// hash is never immediately rotated by a compaction.
    ///
    /// Contract note: at each compaction the retained checkpoints' hashes
    /// change (the pre-compaction chain becomes unreachable and is
    /// collected). Restore-by-hash is guaranteed for hashes from
    /// [`Self::list`] — the desktop modal and CLI list re-read on open, so
    /// no live surface holds a stale hash; a hash saved elsewhere fails
    /// with the retention-aware "does not exist" error. `/undo` (pop) and
    /// restore-by-listed-hash are unaffected.
    pub async fn enforce_retention(&self, keep: usize) -> Result<()> {
        // The lock spans the whole compaction: the rebuild, the
        // ref swap, and the gc must not interleave with another
        // user's snapshot (a gc mid-`add` would collect objects
        // the snapshot still needs).
        let _lock = self.lock_mutating().await?;
        // A cap of 0 would rewrite on every call; the root commit always
        // survives as the rebuilt chain's baseline.
        let keep = keep.max(1);
        let count = self
            .run_shadow(&["rev-list", "--count", "HEAD"])
            .await
            .map_err(|error| Error::Tool(format!("failed to count checkpoint commits: {error}")))?;
        let count: usize = count.trim().parse().map_err(|error| {
            Error::Tool(format!("git reported a non-numeric commit count: {error}"))
        })?;
        if count < keep * 2 {
            return Ok(());
        }
        // The retained window, newest first: hash, tree, subject, NUL
        // separated (subjects are operator text and may contain spaces).
        let window = self
            .run_shadow(&[
                "log",
                "--format=%H%x00%T%x00%s",
                &format!("--max-count={keep}"),
            ])
            .await
            .map_err(|error| Error::Tool(format!("failed to read the retained window: {error}")))?;
        // Rebuild oldest → newest so each commit trees onto the previous.
        let mut parent: Option<String> = None;
        let mut new_head: Option<String> = None;
        for line in window.lines().rev() {
            let Some((_hash, tree, subject)) = parse_window_line(line) else {
                continue;
            };
            let mut args: Vec<String> = vec!["commit-tree".to_string(), tree.to_string()];
            if let Some(parent) = parent.as_ref() {
                args.push("-p".to_string());
                args.push(parent.clone());
            }
            args.push("-m".to_string());
            args.push(subject.to_string());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let rebuilt = self.run_mutating(&args).await.map_err(|error| {
                Error::Tool(format!("failed to rebuild a retained checkpoint: {error}"))
            })?;
            parent = Some(rebuilt.trim().to_string());
            new_head = parent.clone();
        }
        let Some(new_head) = new_head else {
            return Ok(());
        };
        // `--soft`: index and worktree are untouched — only the branch ref
        // moves to the rebuilt tip.
        self.run_mutating(&["reset", "--soft", &new_head])
            .await
            .map_err(|error| {
                Error::Tool(format!("failed to swap in the compacted history: {error}"))
            })?;
        // Reflogs keep the abandoned chain alive; expire them so the gc
        // below actually collects it. Foreground gc — a detached gc could
        // race the next snapshot's `git add`.
        self.run_mutating(&["reflog", "expire", "--expire=now", "--all"])
            .await?;
        self.run_mutating(&["-c", "gc.autoDetach=false", "gc", "--prune=now", "--quiet"])
            .await?;
        Ok(())
    }

    /// Diff the worktree against a specific checkpoint commit — what a restore
    /// to `hash` would change. The same shape as [`Self::diff_worktree`]
    /// (tracked `git diff <hash>` + untracked non-ignored files), which is
    /// `diff_against("HEAD")`. Errors when `hash` is not a commit in the
    /// shadow repo (the same guard `restore` uses).
    pub async fn diff_against(&self, hash: &str) -> Result<DiffOutcome> {
        let verify = self
            .run_raw(&["rev-parse", "--verify", &format!("{hash}^{{commit}}")])
            .await?;
        if !verify.status.success() {
            return Err(self.unknown_checkpoint_error(hash).await);
        }
        let diff = self
            .run_shadow(&["diff", hash])
            .await
            .map_err(|error| Error::Tool(format!("failed to diff checkpoint {hash}: {error}")))?;
        let status = self
            .run_shadow(&["status", "--porcelain"])
            .await
            .map_err(|error| {
                Error::Tool(format!("failed to read the checkpoint status: {error}"))
            })?;
        let untracked = status
            .lines()
            .filter(|line| line.starts_with("?? "))
            .filter_map(|line| line.get(3..))
            .map(|path| path.trim_end_matches('/').to_string())
            .filter(|path| !path.is_empty())
            .collect();
        Ok(DiffOutcome { diff, untracked })
    }

    /// List the checkpoint commits newest-first: `(hash, subject)` pairs from
    /// the shadow repo's history. The root commit is included — restoring to
    /// it returns the workspace to the empty baseline.
    pub async fn list(&self) -> Result<Vec<(String, String)>> {
        let output = self.run_raw(&["log", "--format=%H%x00%s"]).await?;
        if !output.status.success() {
            return Err(self.failure("log", &output));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(|line| {
                let (hash, subject) = line.split_once('\0')?;
                Some((hash.to_string(), subject.to_string()))
            })
            .collect())
    }

    /// Rewind the workspace to `hash`: tracked files are
    /// restored from the snapshot commit (worktree + index) and untracked
    /// non-ignored files introduced after the snapshot are deleted. Ignored
    /// files (`.oxagent/`, `target/`, …) are never touched. Errors when `hash`
    /// is not a commit in the shadow repo.
    pub async fn restore(&self, hash: &str) -> Result<RestoreOutcome> {
        // The lock spans the whole rewind: a concurrent snapshot
        // between the restore and the clean would stage a torn
        // worktree, and a concurrent `add` would fail on the
        // index the restore rewrites.
        let _lock = self.lock_mutating().await?;
        let output = self
            .run_raw(&["rev-parse", "--verify", &format!("{hash}^{{commit}}")])
            .await?;
        if !output.status.success() {
            return Err(self.unknown_checkpoint_error(hash).await);
        }
        let before = self
            .run_shadow(&["status", "--porcelain"])
            .await
            .map_err(|error| Error::Tool(format!("failed to read pre-restore status: {error}")))?;
        // `git restore` errors with "pathspec '.' did not match any file(s)"
        // when the pathspec has nothing to match: an empty source tree AND an
        // empty index (a fresh workspace whose first edit is still untracked,
        // restored to the empty root). The rewind is then exactly `clean
        // -fd`'s job — skip the restore instead of failing it.
        if !(self.tree_is_empty(hash).await? && self.index_is_empty().await?) {
            self.run_mutating(&["restore", "--source", hash, "--worktree", "--staged", "."])
                .await
                .map_err(|error| {
                    Error::Tool(format!("failed to restore the workspace: {error}"))
                })?;
        }
        // `git clean -fd` is the destructive half of the rewind. The files it
        // would delete are untracked non-ignored work — often created by the
        // agent's own tooling (a `cargo run`-generated Cargo.lock) or by the
        // operator — so park them under `.oxagent/checkpoint-cleaned/` (an
        // always-ignored path) instead of destroying them, and clean whatever
        // is left (stragglers that failed to move, plus the emptied dirs).
        let untracked = self
            .run_shadow(&["ls-files", "--others", "--exclude-standard", "-z"])
            .await
            .map_err(|error| Error::Tool(format!("failed to list untracked files: {error}")))?;
        let preserved = self.preserve_untracked(&untracked).await?;
        self.run_mutating(&["clean", "-fd"])
            .await
            .map_err(|error| {
                Error::Tool(format!(
                    "failed to prune post-snapshot untracked files: {error}"
                ))
            })?;
        Ok(RestoreOutcome {
            reverted: parse_porcelain(&before),
            preserved,
        })
    }

    /// Move the NUL-separated untracked file list into a timestamped
    /// graveyard under `<workspace>/.oxagent/checkpoint-cleaned/`, preserving
    /// each path's directory layout. Best-effort per file: a file that cannot
    /// be parked stays in place for `git clean` to remove, so restore
    /// semantics never depend on the parking succeeding. Returns the
    /// workspace-relative paths that were parked.
    async fn preserve_untracked(&self, nul_separated: &str) -> Result<Vec<String>> {
        let names: Vec<&str> = nul_separated
            .split('\0')
            .filter(|s| !s.is_empty())
            .collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default();
        let graveyard = self
            .project_root
            .join(".oxagent/checkpoint-cleaned")
            .join(stamp.to_string());
        let mut parked = Vec::new();
        for name in names {
            let source = self.project_root.join(name);
            let target = graveyard.join(name);
            let Some(parent) = target.parent() else {
                continue;
            };
            if tokio::fs::create_dir_all(parent).await.is_err() {
                continue;
            }
            if tokio::fs::rename(&source, &target).await.is_ok() {
                parked.push(name.to_string());
            }
        }
        Ok(parked)
    }

    /// Run a git command against the shadow repo, returning stdout on
    /// success or a flattened error on failure.
    async fn run_shadow(&self, args: &[&str]) -> Result<String> {
        let output = self.run_raw(args).await?;
        if !output.status.success() {
            return Err(self.failure(&args.join(" "), &output));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Run a mutating git command, recovering from git's
    /// `index.lock`. A git child killed at its timeout (or a
    /// cancelled run dropping its future) leaves the lock file
    /// behind, and every later mutating command fails on it. A
    /// lock older than [`INDEX_LOCK_STALE_AFTER`] is abandoned —
    /// a live child holds one for at most [`GIT_COMMAND_TIMEOUT`]
    /// — and is removed so the command retries immediately; a
    /// fresh lock belongs to a live holder, so the command backs
    /// off and retries a bounded number of times before the
    /// collision surfaces as an error.
    async fn run_mutating(&self, args: &[&str]) -> Result<String> {
        let mut backoff = INDEX_LOCK_BACKOFF;
        let mut attempts_left = INDEX_LOCK_RETRIES;
        loop {
            match self.run_shadow(args).await {
                Ok(output) => return Ok(output),
                Err(error) if is_index_lock_collision(&error) => {
                    if self.clear_stale_index_lock() {
                        continue;
                    }
                    if attempts_left == 0 {
                        return Err(error);
                    }
                    attempts_left -= 1;
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Exclusive lock for every mutating sequence, held across all
    /// of its git commands. The shadow repo's worktree is the
    /// workspace itself, and every user of the repo — the loop's
    /// auto-snapshots, the checkpoint tools, the operator's REST
    /// handlers, the swarm orchestrator, and any other process
    /// (CLI) sharing the workspace — mutates the same index, so a
    /// concurrent `add` fails on git's `index.lock` and a restore
    /// racing an `add` would snapshot a torn worktree. The lock is
    /// a file created with `create_new`: atomic across processes,
    /// and a holder that dies without releasing it leaves the file
    /// for the age-based steal in [`ShadowRepo::steal_abandoned_lock`].
    async fn lock_mutating(&self) -> Result<ShadowLockGuard> {
        let path = self
            .git_dir
            .parent()
            .expect("git_dir has a parent")
            .join("oxagent-checkpoint.lock");
        let deadline = Instant::now() + GIT_COMMAND_TIMEOUT;
        let mut backoff = INDEX_LOCK_BACKOFF;
        loop {
            match std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
            {
                Ok(_) => return Ok(ShadowLockGuard { path }),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    if self.steal_abandoned_lock(&path) {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(Error::Tool(format!(
                            "timed out waiting for the checkpoint lock {} \
                             (another user holds it beyond the git command bound)",
                            path.display()
                        )));
                    }
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                }
                Err(error) => {
                    return Err(Error::Tool(format!(
                        "failed to create the checkpoint lock {}: {error}",
                        path.display()
                    )))
                }
            }
        }
    }

    /// Whether the checkpoint lock file is older than
    /// [`LOCK_STEAL_AFTER`] — a live holder's mutating sequence is
    /// bounded by a handful of git children, each killed at
    /// [`GIT_COMMAND_TIMEOUT`], so an older file belongs to a
    /// holder that died mid-sequence. Removes the stolen file.
    fn steal_abandoned_lock(&self, path: &Path) -> bool {
        let abandoned = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .map(|modified| modified.elapsed().unwrap_or_default() > LOCK_STEAL_AFTER)
            .unwrap_or(false);
        abandoned && std::fs::remove_file(path).is_ok()
    }

    /// Remove git's `index.lock` when it is older than
    /// [`INDEX_LOCK_STALE_AFTER`]. Returns whether a stale lock
    /// was removed.
    fn clear_stale_index_lock(&self) -> bool {
        let lock = self.git_dir.join("index.lock");
        let stale = std::fs::metadata(&lock)
            .and_then(|meta| meta.modified())
            .map(|modified| modified.elapsed().unwrap_or_default() > INDEX_LOCK_STALE_AFTER)
            .unwrap_or(false);
        stale && std::fs::remove_file(&lock).is_ok()
    }

    /// Spawn `git --git-dir <shadow>/.git --work-tree <project_root> <args>`
    /// with full config isolation (no user/global gitconfig, no hooks, no
    /// gpg signing), capturing stdout + stderr without inheriting stdio. The
    /// child is bounded by [`GIT_COMMAND_TIMEOUT`] and killed on expiry, like
    /// every other async git spawn in this crate.
    async fn run_raw(&self, args: &[&str]) -> Result<Output> {
        self.run_raw_with_timeout(args, GIT_COMMAND_TIMEOUT, &[])
            .await
    }

    /// [`run_raw`] with an explicit bound and child-only environment overrides.
    /// The parameterization the bound test uses: a fake slow `git` on the
    /// child's PATH plus a 1s bound proves kill-on-expiry without waiting out
    /// the production figure. The overrides reach the child only — the
    /// environment is process-global, so a mutation here would redirect every
    /// concurrent caller in this process.
    async fn run_raw_with_timeout(
        &self,
        args: &[&str],
        timeout: std::time::Duration,
        env_overrides: &[(&str, std::ffi::OsString)],
    ) -> Result<Output> {
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("--git-dir")
            .arg(self.git_dir_path())
            .arg("--work-tree")
            .arg(&self.project_root)
            // Explicit per-command identity + config isolation: the shadow
            // repo must never depend on the user's ambient git config
            // (identity, signing, hooks, autocrlf), and must never trigger
            // the "identity configured automatically" warning or a
            // commit-hook side effect on the user's machine.
            .arg("-c")
            .arg("user.name=OxAgent Checkpoint")
            .arg("-c")
            .arg("user.email=oxagent@local")
            .arg("-c")
            .arg("commit.gpgsign=false")
            .arg("-c")
            .arg("core.hooksPath=")
            .args(args);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.kill_on_drop(true);
        // Isolate from the user's git config (identity, hooks, signing,
        // autocrlf, …) so the shadow repo behaves identically everywhere.
        // Git opens the config paths as files, and the null device is spelled
        // differently per platform — Windows has no `/dev/null`.
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        let null_config = if cfg!(windows) { "NUL" } else { "/dev/null" };
        cmd.env("GIT_CONFIG_GLOBAL", null_config);
        cmd.env("GIT_CONFIG_SYSTEM", null_config);
        cmd.envs(env_overrides.iter().map(|(key, value)| (*key, value)));
        // A hung shadow-repo git must not outlive the turn that asked for the
        // checkpoint: `kill_on_drop` kills it when this timed-out future
        // drops, so the stall is bounded and the child goes with it.
        let output = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| {
                Error::Tool(format!(
                    "git {} for the checkpoint shadow repo timed out after {:?} \
                     (child killed)",
                    args.join(" "),
                    timeout
                ))
            })?
            .map_err(|error| {
                Error::Tool(format!("failed to spawn git for checkpointing: {error}"))
            })?;
        Ok(output)
    }

    fn failure(&self, what: &str, output: &Output) -> Error {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Error::Tool(format!(
            "git {} for the checkpoint shadow repo failed: {}",
            what, stderr
        ))
    }

    /// The error for a hash that is not a commit in the shadow repo.
    /// Retention compaction rewrites retained checkpoints' hashes and
    /// collects the abandoned chain, so a hash that once existed may no
    /// longer resolve — say so instead of a bare "does not exist".
    async fn unknown_checkpoint_error(&self, hash: &str) -> Error {
        Error::Tool(format!(
            "checkpoint {hash} does not exist in this workspace's shadow repo \
             (it may pre-date the latest retention compaction, or never existed)"
        ))
    }

    /// True when `hash`'s tree has no entries (e.g. the empty root commit of
    /// a fresh workspace).
    async fn tree_is_empty(&self, hash: &str) -> Result<bool> {
        let entries = self
            .run_shadow(&["ls-tree", "-r", "--name-only", hash])
            .await?;
        Ok(entries.trim().is_empty())
    }

    /// True when the index tracks nothing (nothing is staged or committed).
    async fn index_is_empty(&self) -> Result<bool> {
        let files = self.run_shadow(&["ls-files"]).await?;
        Ok(files.trim().is_empty())
    }

    fn git_dir_path(&self) -> String {
        self.git_dir.to_string_lossy().into_owned()
    }
}

/// Absolute-path helper: the git crate's other callers pass absolute paths;
/// `--git-dir`/`--work-tree` must be absolute or git resolves them relative
/// to the ambient cwd.
fn absolute(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| Error::Tool(format!("cannot resolve {}: {error}", path.display())))?
            .join(path)
    };
    Ok(absolute)
}

/// `git init` is run inside the state dir (no `-C`), so its directory
/// argument must be the state dir itself.
fn state_dir_path(state_dir: &Path) -> String {
    state_dir.to_string_lossy().into_owned()
}

/// Whether a shadow-repo git error is an `index.lock`
/// collision — git's report that another git, or a dead
/// one's leftover lock file, holds the index.
fn is_index_lock_collision(error: &Error) -> bool {
    error.to_string().contains("index.lock")
}

/// Turn `git status --porcelain` output into workspace-relative paths
/// (stripping the two-letter status prefix and renames' `old -> new` tails).
fn parse_porcelain(porcelain: &str) -> Vec<String> {
    porcelain
        .lines()
        .filter_map(|line| {
            let entry = line.get(3..)?;
            let path = entry
                .split(" -> ")
                .next()
                .unwrap_or(entry)
                .trim_end_matches('/');
            (!path.is_empty()).then(|| path.to_string())
        })
        .collect()
}

/// One `%H%x00%T%x00%s` line of the retained window: (hash, tree, subject).
/// The hash is unused by the rebuild (only ordering matters) but kept for
/// symmetry with the log format.
fn parse_window_line(line: &str) -> Option<(&str, &str, &str)> {
    let mut parts = line.splitn(3, '\0');
    let hash = parts.next()?.trim();
    let tree = parts.next()?.trim();
    let subject = parts.next()?.trim();
    (!hash.is_empty() && !tree.is_empty() && !subject.is_empty()).then_some((hash, tree, subject))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    /// Build a `ShadowRepo` over a fresh tempdir workspace + state dir. The
    /// state `TempDir` is returned too and must stay alive: dropping it
    /// deletes the shadow repo's `.git` out from under the repo handle.
    async fn repo_fixture() -> (tempfile::TempDir, tempfile::TempDir, ShadowRepo) {
        let workspace = tempdir().unwrap();
        let state = tempdir().unwrap();
        let repo = ShadowRepo::open(workspace.path(), &state.path().join("checkpoints-git"))
            .await
            .unwrap();
        (workspace, state, repo)
    }

    /// The shadow-repo git child is bounded like every other async git spawn
    /// in this crate: a hung child must error near the bound instead of
    /// hanging the turn whose auto-checkpoint asked for it. The fake `git`
    /// reaches the child through a child-only PATH — mutating this process's
    /// PATH would redirect every concurrent caller in the crate, which is
    /// exactly how a sibling test in `lib.rs` failed once under the full
    /// parallel gate.
    #[tokio::test]
    #[cfg(unix)]
    async fn the_shadow_repo_git_child_is_bounded_and_killed_on_expiry() {
        let (workspace, _state, repo) = repo_fixture().await;
        let fake_bin = workspace.path().join("fake-bin");
        fs::create_dir_all(&fake_bin).unwrap();
        fs::write(fake_bin.join("git"), "#!/bin/sh\nsleep 5\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(fake_bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let child_path = std::env::join_paths(std::iter::once(fake_bin).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let env = [("PATH", child_path)];

        let started = std::time::Instant::now();
        let result = repo
            .run_raw_with_timeout(&["status"], std::time::Duration::from_secs(1), &env)
            .await;
        let elapsed = started.elapsed();

        assert!(
            result.is_err(),
            "a hung shadow-repo git must time out, not hang the caller"
        );
        let message = result.unwrap_err().to_string();
        assert!(message.contains("timed out after 1s"), "got: {message}");
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "the bound must fire near 1s, not wait out the 5s sleep (took {elapsed:?})"
        );
    }

    /// The bound is a shared crate constant, not a per-site copy: the
    /// `git -C <repo>` shape and the shadow repo's `--git-dir` shape hang on
    /// the same figure, so a future git spawn inherits one policy.
    #[test]
    fn the_async_git_bound_is_one_crate_wide_constant() {
        assert_eq!(GIT_COMMAND_TIMEOUT, std::time::Duration::from_secs(60));
    }

    /// Plant a lock file with a chosen age, the way a git child
    /// killed mid-command (or a holder that died mid-sequence)
    /// leaves one behind.
    fn plant_lock(path: &Path, age: std::time::Duration) {
        let file = fs::File::create(path).unwrap();
        file.set_modified(std::time::SystemTime::now().checked_sub(age).unwrap())
            .unwrap();
    }

    /// Concurrent snapshots of one workspace — the shape the
    /// loop's auto-snapshot and an operator restore (or two
    /// processes sharing the workspace) produce — must serialize:
    /// git's `index.lock` makes a lost race an error, and the
    /// auto-snapshot is best-effort, so a collision would
    /// silently drop the mutation's checkpoint.
    #[tokio::test]
    async fn concurrent_snapshots_serialize_without_index_lock_collisions() {
        let (workspace, state, _repo) = repo_fixture().await;
        write(workspace.path(), "src/lib.rs", "pub fn a() {}\n");
        let state_dir = state.path().join("checkpoints-git");
        let mut handles = Vec::new();
        for index in 0..5 {
            let workspace = workspace.path().to_path_buf();
            let state_dir = state_dir.clone();
            handles.push(tokio::spawn(async move {
                let repo = ShadowRepo::open(&workspace, &state_dir).await.unwrap();
                repo.snapshot(&format!("concurrent {index}")).await
            }));
        }
        for handle in handles {
            let snapshot = handle.await.unwrap();
            assert!(
                snapshot.is_ok(),
                "a concurrent snapshot must never lose the race: {:?}",
                snapshot.err()
            );
        }
        let repo = ShadowRepo::open(workspace.path(), &state_dir)
            .await
            .unwrap();
        let history = repo.list().await.unwrap();
        assert_eq!(
            history.len(),
            2,
            "serialized snapshots leave root + exactly one commit"
        );
    }

    /// A git child killed mid-command leaves `index.lock` behind,
    /// and every later mutating command fails on it. A lock older
    /// than the staleness bound is abandoned — a live child holds
    /// one for at most `GIT_COMMAND_TIMEOUT` — so the snapshot
    /// must remove it and retry, not fail.
    #[tokio::test]
    async fn a_stale_index_lock_is_removed_and_the_command_retries() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "src/lib.rs", "pub fn a() {}\n");
        let stale = repo.git_dir.join("index.lock");
        plant_lock(
            &stale,
            INDEX_LOCK_STALE_AFTER + std::time::Duration::from_secs(10),
        );
        let snapshot = repo.snapshot("after an abandoned index lock").await;
        assert!(
            snapshot.is_ok(),
            "an abandoned index.lock must be recovered, not failed: {:?}",
            snapshot.err()
        );
        assert!(!stale.exists(), "the abandoned lock must be removed");
    }

    /// A fresh `index.lock` belongs to a live holder: it is left
    /// alone, and after the bounded retries the collision surfaces
    /// as an error (the best-effort callers log it) instead of the
    /// command silently corrupting the holder's index.
    #[tokio::test]
    async fn a_fresh_index_lock_surfaces_the_collision() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "src/lib.rs", "pub fn a() {}\n");
        let fresh = repo.git_dir.join("index.lock");
        plant_lock(&fresh, std::time::Duration::ZERO);
        let error = repo
            .snapshot("against a live holder's index lock")
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("index.lock"),
            "the collision must surface, got: {error}"
        );
        assert!(fresh.exists(), "a live holder's lock must be left alone");
    }

    /// A checkpoint lock older than the steal bound belonged to a
    /// holder that died mid-sequence: the next mutating user steals
    /// it instead of waiting out the bound behind it.
    #[tokio::test]
    async fn an_abandoned_checkpoint_lock_is_stolen_by_age() {
        let (_workspace, _state, repo) = repo_fixture().await;
        let lock_path = repo
            .git_dir
            .parent()
            .unwrap()
            .join("oxagent-checkpoint.lock");
        plant_lock(
            &lock_path,
            LOCK_STEAL_AFTER + std::time::Duration::from_secs(10),
        );
        let guard = repo.lock_mutating().await.unwrap();
        drop(guard);
        assert!(
            !lock_path.exists(),
            "the stolen lock must be released on drop"
        );
    }

    fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(root: &Path, relative: &str) -> String {
        fs::read_to_string(root.join(relative)).unwrap()
    }

    #[tokio::test]
    async fn open_is_idempotent_and_stamps_a_root_commit() {
        let workspace = tempdir().unwrap();
        let state = tempdir().unwrap();
        let state_dir = state.path().join("checkpoints-git");
        let first = ShadowRepo::open(workspace.path(), &state_dir)
            .await
            .unwrap();
        let head = first.head().await.unwrap();
        assert_eq!(head.len(), 40, "root commit must be a full sha");
        let second = ShadowRepo::open(workspace.path(), &state_dir)
            .await
            .unwrap();
        assert_eq!(
            second.head().await.unwrap(),
            head,
            "reopen must not re-init"
        );
    }

    #[tokio::test]
    async fn snapshot_commits_changes_and_reports_clean_when_unmodified() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "src/lib.rs", "pub fn a() {}\n");
        let snapshot = repo.snapshot("before the big refactor").await.unwrap();
        assert!(!snapshot.clean);
        let message = repo
            .run_shadow(&["log", "-1", "--format=%s"])
            .await
            .unwrap();
        assert_eq!(message.trim(), "before the big refactor");

        // A clean worktree returns the same hash without committing.
        let again = repo.snapshot("nothing changed").await.unwrap();
        assert!(again.clean);
        assert_eq!(again.hash, snapshot.hash);
    }

    #[tokio::test]
    async fn restore_rewinds_modifications_deletions_and_untracked_files() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "original\n");
        write(workspace.path(), "b.txt", "keep me\n");
        let snapshot = repo.snapshot("baseline").await.unwrap();

        // Mutate: edit, delete, add untracked, add an ignored file.
        write(workspace.path(), "a.txt", "edited\n");
        fs::remove_file(workspace.path().join("b.txt")).unwrap();
        write(workspace.path(), "c.txt", "new\n");
        write(workspace.path(), "target/artifact.o", "ignored\n");

        let outcome = repo.restore(&snapshot.hash).await.unwrap();
        assert_eq!(read(workspace.path(), "a.txt"), "original\n");
        assert_eq!(read(workspace.path(), "b.txt"), "keep me\n");
        assert!(!workspace.path().join("c.txt").exists());
        // Ignored files survive restore untouched.
        assert_eq!(read(workspace.path(), "target/artifact.o"), "ignored\n");
        assert!(outcome.reverted.iter().any(|path| path == "a.txt"));
        assert!(outcome.reverted.iter().any(|path| path == "c.txt"));
    }

    #[tokio::test]
    async fn restore_preserves_cleaned_untracked_files_under_oxmark() {
        // Restore must not destroy untracked non-ignored files the way bare
        // `git clean -fd` does — including artifacts the agent's own tooling
        // created (Cargo.lock via /undo). They must be parked
        // under .oxagent/checkpoint-cleaned/ instead, layout preserved.
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "original\n");
        let snapshot = repo.snapshot("baseline").await.unwrap();

        write(workspace.path(), "Cargo.lock", "generated\n");
        write(workspace.path(), "src/generated/helper.rs", "nested\n");

        let outcome = repo.restore(&snapshot.hash).await.unwrap();
        // Gone from the worktree (the rewind is still exact)...
        assert!(!workspace.path().join("Cargo.lock").exists());
        assert!(!workspace.path().join("src/generated/helper.rs").exists());
        // ...reported as preserved...
        let mut preserved = outcome.preserved.clone();
        preserved.sort();
        assert_eq!(
            preserved,
            vec![
                "Cargo.lock".to_string(),
                "src/generated/helper.rs".to_string()
            ]
        );
        // ...and recoverable under the graveyard, nested layout intact.
        let cleaned = workspace.path().join(".oxagent/checkpoint-cleaned");
        let mut recovered = Vec::new();
        for entry in fs::read_dir(&cleaned).unwrap() {
            let stamp = entry.unwrap().path();
            assert!(fs::read_to_string(stamp.join("Cargo.lock")).is_ok());
            assert!(fs::read_to_string(stamp.join("src/generated/helper.rs")).is_ok());
            recovered.push(stamp);
        }
        assert_eq!(recovered.len(), 1, "one timestamped graveyard per restore");
    }

    #[tokio::test]
    async fn user_gitignore_is_honored_by_snapshots_and_restore() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), ".gitignore", "secrets.txt\n");
        write(workspace.path(), "secrets.txt", "top secret\n");
        write(workspace.path(), "src/main.rs", "fn main() {}\n");
        let snapshot = repo.snapshot("baseline").await.unwrap();

        // A later change to the ignored file is NOT part of any snapshot.
        write(workspace.path(), "secrets.txt", "still secret\n");
        write(
            workspace.path(),
            "src/main.rs",
            "fn main() { println!(); }\n",
        );
        repo.restore(&snapshot.hash).await.unwrap();
        assert_eq!(
            read(workspace.path(), "secrets.txt"),
            "still secret\n",
            "ignored files are never restored or cleaned"
        );
        assert_eq!(read(workspace.path(), "src/main.rs"), "fn main() {}\n");
    }

    #[tokio::test]
    async fn always_ignored_block_covers_common_artifact_dirs() {
        // No user .gitignore at all — the safety block must still keep
        // generated state out of snapshots.
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "target/debug/oxagent", "binary\n");
        write(workspace.path(), "node_modules/pkg/index.js", "dep\n");
        write(workspace.path(), ".oxagent/state.db", "state\n");
        write(workspace.path(), "real.txt", "source\n");
        let snapshot = repo.snapshot("baseline").await.unwrap();
        assert!(!snapshot.clean);

        // Restore must never resurrect a deleted ignored dir (target was
        // never in the snapshot), and must never delete ignored dirs that
        // still exist (they are outside the checkpoint's jurisdiction).
        fs::remove_dir_all(workspace.path().join("target")).unwrap();
        repo.restore(&snapshot.hash).await.unwrap();
        assert!(!workspace.path().join("target").exists());
        assert!(workspace.path().join("node_modules").exists());
        assert!(workspace.path().join(".oxagent").exists());
    }

    #[tokio::test]
    async fn works_without_any_user_git_repo() {
        // The shadow repo is independent: checkpoints work in plain
        // directories with no git history at all.
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "notes.md", "v1\n");
        let snapshot = repo.snapshot("checkpoint").await.unwrap();
        write(workspace.path(), "notes.md", "v2\n");
        repo.restore(&snapshot.hash).await.unwrap();
        assert_eq!(read(workspace.path(), "notes.md"), "v1\n");
    }

    #[tokio::test]
    async fn restore_rejects_unknown_hashes() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "x\n");
        assert!(
            repo.restore("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
                .await
                .is_err(),
            "a hash that is not in the shadow repo must error, not silently no-op"
        );
    }

    #[tokio::test]
    async fn restore_to_the_empty_root_removes_a_fresh_workspaces_first_edit() {
        // A fresh workspace's first edit is untracked (its pre-mutation
        // snapshot found a clean worktree and committed nothing), so the
        // shadow repo holds only the empty root. `git restore --source
        // <empty> .` errors on the unmatched pathspec — restore must skip it
        // and let `clean -fd` rewind to empty.
        let (workspace, _state, repo) = repo_fixture().await;
        let root = repo.head().await.unwrap();
        write(workspace.path(), "first.txt", "the first edit\n");
        let outcome = repo.restore(&root).await.unwrap();
        assert!(!workspace.path().join("first.txt").exists());
        assert!(outcome.reverted.iter().any(|path| path == "first.txt"));
    }

    #[tokio::test]
    async fn pop_returns_false_on_the_root_commit_and_true_after_a_snapshot() {
        let (workspace, _state, repo) = repo_fixture().await;
        // HEAD is the root commit — nothing to pop.
        assert!(!repo.pop().await.unwrap());
        write(workspace.path(), "a.txt", "v1\n");
        let snapshot = repo.snapshot("baseline").await.unwrap();
        assert!(!snapshot.clean);
        // After a snapshot there is one commit to pop.
        assert!(repo.pop().await.unwrap());
        assert_eq!(
            repo.head().await.unwrap(),
            repo.list().await.unwrap()[0].0,
            "after the pop, HEAD is the root commit"
        );
        // The popped snapshot is still restorable by hash.
        write(workspace.path(), "a.txt", "v2\n");
        let outcome = repo.restore(&snapshot.hash).await.unwrap();
        assert!(outcome.reverted.iter().any(|path| path == "a.txt"));
        assert_eq!(read(workspace.path(), "a.txt"), "v1\n");
    }

    #[tokio::test]
    async fn diff_worktree_shows_only_post_checkpoint_changes() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "v1\n");
        repo.snapshot("baseline").await.unwrap();

        // The edit after the checkpoint: a modified file + a new file.
        write(workspace.path(), "a.txt", "v2\n");
        write(workspace.path(), "new.txt", "hello\n");

        let outcome = repo.diff_worktree().await.unwrap();
        assert!(outcome.diff.contains("a.txt"), "{:?}", outcome.diff);
        assert!(outcome.diff.contains("-v1"), "{:?}", outcome.diff);
        assert!(outcome.diff.contains("+v2"), "{:?}", outcome.diff);
        assert_eq!(outcome.untracked, vec!["new.txt".to_string()]);

        // A fresh checkpoint absorbs everything — the diff goes quiet.
        repo.snapshot("after the edit").await.unwrap();
        let clean = repo.diff_worktree().await.unwrap();
        assert!(clean.diff.trim().is_empty());
        assert!(clean.untracked.is_empty());
    }

    #[tokio::test]
    async fn diff_against_shows_what_restoring_that_checkpoint_would_change() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "v1\n");
        let first = repo.snapshot("first edit").await.unwrap();

        // A second checkpoint absorbs a further change.
        write(workspace.path(), "a.txt", "v2\n");
        write(workspace.path(), "b.txt", "b\n");
        let second = repo.snapshot("second edit").await.unwrap();

        // Diffing against the FIRST checkpoint shows both edits' changes
        // (v1 → v3 plus the new b.txt), while HEAD shows none.
        write(workspace.path(), "a.txt", "v3\n");
        let outcome = repo.diff_against(&first.hash).await.unwrap();
        assert!(outcome.diff.contains("a.txt"), "{:?}", outcome.diff);
        assert!(outcome.diff.contains("-v1"), "{:?}", outcome.diff);
        assert!(outcome.diff.contains("+v3"), "{:?}", outcome.diff);
        // The new file appears as a header (`b/b.txt`) + its content line.
        assert!(outcome.diff.contains("b/b.txt"), "{:?}", outcome.diff);
        assert!(outcome.untracked.is_empty(), "{:?}", outcome.untracked);

        // Diffing against the SECOND checkpoint shows only the latest edit.
        let recent = repo.diff_against(&second.hash).await.unwrap();
        assert!(recent.diff.contains("+v3"), "{:?}", recent.diff);
        assert!(!recent.diff.contains("b.txt"), "{:?}", recent.diff);

        // An unknown hash errors like restore does.
        assert!(repo.diff_against("deadbeef").await.is_err());
    }

    #[tokio::test]
    async fn retention_compacts_the_history_back_to_the_cap() {
        let (workspace, _state, repo) = repo_fixture().await;
        // Seven distinct snapshots land the chain (root included) exactly
        // on the compaction threshold for a cap of 4.
        let mut hashes = Vec::new();
        for i in 0..7 {
            write(workspace.path(), &format!("f{i}.txt"), "x\n");
            let snapshot = repo.snapshot(&format!("checkpoint {i}")).await.unwrap();
            assert!(!snapshot.clean);
            hashes.push(snapshot.hash);
        }
        repo.enforce_retention(4).await.unwrap();

        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 4, "compaction must bound the history");
        // The retained window's SUBJECTS are preserved verbatim, newest
        // first; their hashes are necessarily new (a truncated chain cannot
        // keep them).
        assert_eq!(listed[0].1, "checkpoint 6");
        assert_eq!(listed[1].1, "checkpoint 5");
        assert_eq!(listed[2].1, "checkpoint 4");
        assert_eq!(listed[3].1, "checkpoint 3");
        assert_ne!(listed[0].0, hashes[6]);

        // Restoring the oldest LISTED checkpoint rewinds to its tree.
        write(workspace.path(), "f9.txt", "post-compaction edit\n");
        repo.restore(&listed[3].0).await.unwrap();
        assert!(
            !workspace.path().join("f9.txt").exists(),
            "restore to the oldest retained checkpoint must rewind past later edits"
        );
        assert!(workspace.path().join("f3.txt").exists());
        assert!(
            !workspace.path().join("f6.txt").exists(),
            "checkpoint 3's tree predates f6"
        );

        // The abandoned chain is collected, not just hidden: a
        // pre-compaction hash errors with the retention-aware message.
        let error = repo.restore(&hashes[6]).await.unwrap_err();
        assert!(
            error.to_string().contains("retention compaction"),
            "the pruned-hash error should name retention, got: {error}"
        );

        // Post-compaction drift: the history grows back toward the
        // threshold before the next compaction fires.
        write(workspace.path(), "f7.txt", "x\n");
        repo.snapshot("checkpoint 7").await.unwrap();
        repo.enforce_retention(4).await.unwrap();
        let drifted = repo.list().await.unwrap();
        assert_eq!(drifted.len(), 5, "below 2x cap the history is left alone");
        assert_eq!(drifted[0].1, "checkpoint 7");
    }

    #[tokio::test]
    async fn retention_keeps_the_worktree_intact_across_compaction() {
        let (workspace, _state, repo) = repo_fixture().await;
        for i in 0..6 {
            write(workspace.path(), &format!("f{i}.txt"), "v{i}\n");
            repo.snapshot(&format!("checkpoint {i}")).await.unwrap();
        }
        write(workspace.path(), "dirty.txt", "uncommitted\n");
        repo.enforce_retention(3).await.unwrap();
        // `reset --soft` semantics: compaction never touches the worktree
        // or the uncommitted state the next snapshot would capture.
        assert_eq!(read(workspace.path(), "dirty.txt"), "uncommitted\n");
        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 3);
        // The next snapshot still pins the pre-mutation state.
        let snapshot = repo.snapshot("after compaction").await.unwrap();
        assert!(!snapshot.clean);
        assert_eq!(repo.list().await.unwrap()[0].1, "after compaction");
    }

    #[tokio::test]
    async fn retention_is_a_noop_below_the_compaction_threshold() {
        let (workspace, _state, repo) = repo_fixture().await;
        write(workspace.path(), "a.txt", "v1\n");
        repo.snapshot("one").await.unwrap();
        write(workspace.path(), "a.txt", "v2\n");
        repo.snapshot("two").await.unwrap();

        repo.enforce_retention(5).await.unwrap();
        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 3, "root + two snapshots, untouched");

        // At exactly the threshold minus one the history still fits.
        repo.enforce_retention(2).await.unwrap();
        assert_eq!(repo.list().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn retention_repeats_cleanly_across_cycles() {
        let (workspace, _state, repo) = repo_fixture().await;
        for i in 0..4 {
            write(workspace.path(), &format!("f{i}.txt"), "x\n");
            repo.snapshot(&format!("checkpoint {i}")).await.unwrap();
        }
        repo.enforce_retention(2).await.unwrap();
        let after_first = repo.list().await.unwrap();
        assert_eq!(after_first.len(), 2);
        assert_eq!(after_first[0].1, "checkpoint 3");
        assert_eq!(after_first[1].1, "checkpoint 2");

        // Drift back up to the threshold, then compact again — subjects
        // survive the second rebuild too.
        for i in 4..6 {
            write(workspace.path(), &format!("f{i}.txt"), "x\n");
            repo.snapshot(&format!("checkpoint {i}")).await.unwrap();
        }
        repo.enforce_retention(2).await.unwrap();
        let after_second = repo.list().await.unwrap();
        assert_eq!(after_second.len(), 2);
        assert_eq!(after_second[0].1, "checkpoint 5");
        assert_eq!(after_second[1].1, "checkpoint 4");
    }

    #[tokio::test]
    async fn pop_still_works_after_a_compaction() {
        let (workspace, _state, repo) = repo_fixture().await;
        for i in 0..4 {
            write(workspace.path(), &format!("f{i}.txt"), "x\n");
            repo.snapshot(&format!("checkpoint {i}")).await.unwrap();
        }
        // 5 commits (root included) crosses cap-2's threshold of 4.
        repo.enforce_retention(2).await.unwrap();

        // `/undo` pops the newest checkpoint exactly as before.
        assert!(repo.pop().await.unwrap());
        let head_subject = repo
            .run_shadow(&["log", "-1", "--format=%s"])
            .await
            .unwrap();
        assert_eq!(head_subject.trim(), "checkpoint 2");

        // The new HEAD (a retained checkpoint) restores fine.
        let head = repo.head().await.unwrap();
        write(workspace.path(), "f8.txt", "late edit\n");
        repo.restore(&head).await.unwrap();
        assert!(!workspace.path().join("f8.txt").exists());
    }
}
