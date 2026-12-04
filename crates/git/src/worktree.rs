//! Detached git worktree lifecycle.

use std::path::{Path, PathBuf};

use shared::error::{Error, Result};

use crate::{current_head, run_git_raw, safe_component, worktrees_root};

/// A detached git worktree under OxAgent's central data dir.
///
/// Created via [`Worktree::create`] from a base commit (or HEAD) of a source
/// repo, removed via [`Worktree::dispose`]. The worktree is detached — it
/// checks out a specific commit rather than tracking a branch — so there is no
/// per-worktree branch to clean up on dispose. This matches the prototype's
/// `create_integration_workspace` at `labubu_agi/src/workspace.rs:68`.
///
/// Paths look like `<data_dir>/oxagent/worktrees/<run_id>/worktree/`, where
/// `<data_dir>` is the platform convention (`~/Library/Application Support` on
/// macOS, `~/.local/share` on Linux). See [`worktrees_root`].
#[derive(Debug)]
pub struct Worktree {
    /// Absolute path to the checked-out worktree.
    pub path: PathBuf,
    /// The commit the worktree was checked out from. Useful for diffing the
    /// worktree's changes against its base.
    pub base_revision: String,
    /// The source repo the worktree was created from. Stored so [`dispose`]
    /// can run `git worktree remove` against the repo that owns it without the
    /// caller having to thread the repo back in.
    ///
    /// [`dispose`]: Worktree::dispose
    source_repo: PathBuf,
    /// Exclusive advisory lock held on the run dir's [`OWNER_LOCK_FILE`] for as
    /// long as this worktree is live. The startup sweep skips any run dir whose
    /// lock another process holds, so it can only ever delete genuine orphans —
    /// not a child worktree of a wave running in a different OxAgent process.
    owner_lock: Option<std::fs::File>,
    /// Set once [`Worktree::dispose`] has torn the run dir down, so the `Drop`
    /// leak guard does not repeat the teardown.
    disposed: bool,
}

/// Ownership-lock file inside each run dir (`worktrees/<run>/`), next to the
/// checkout. Whoever can `try_lock` it knows the run is over: the OS drops the
/// lock when the owning process exits, however it exits.
pub const OWNER_LOCK_FILE: &str = ".owner.lock";

/// Take exclusive ownership of a run dir for this process.
///
/// Fails when another live process holds the lock — that dir belongs to a
/// running child, and adopting or recreating it would corrupt that run.
fn take_ownership(dir: &Path) -> Result<std::fs::File> {
    let lock_path = dir.join(OWNER_LOCK_FILE);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| {
            Error::Tool(format!(
                "cannot open worktree ownership lock {}: {}",
                lock_path.display(),
                e
            ))
        })?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::Tool(format!(
            "worktree {} is owned by a live process",
            dir.display()
        ))),
        Err(std::fs::TryLockError::Error(e)) => Err(Error::Tool(format!(
            "cannot lock worktree ownership file {}: {}",
            lock_path.display(),
            e
        ))),
    }
}

impl Worktree {
    /// The source repo this worktree was branched from. Exposed so artifact
    /// capture can create durable refs on the owning repo before the worktree
    /// is disposed — the ref keeps the commit reachable so it survives GC.
    pub fn source_repo(&self) -> &Path {
        &self.source_repo
    }

    /// Create a detached worktree for `run_id` branched from `base` (or HEAD of
    /// `repo` if `base` is `None`).
    ///
    /// The worktree is placed under [`worktrees_root`] at
    /// `worktrees/<safe(run_id)>/worktree/`. Parent dirs are created if
    /// missing. Refuses to overwrite an existing path — the caller is expected
    /// to pass a unique `run_id`.
    pub async fn create(repo: &Path, run_id: &str, base: Option<&str>) -> Result<Worktree> {
        let base_revision = match base {
            Some(rev) => rev.trim().to_string(),
            None => current_head(repo).await?,
        };
        if base_revision.is_empty() {
            return Err(Error::Tool(format!(
                "cannot create worktree: base revision is empty for repo {}",
                repo.display()
            )));
        }

        let dir = worktrees_root().join(safe_component(run_id));
        if let Some(parent) = dir.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                Error::Tool(format!(
                    "create worktree parent {}: {}",
                    parent.display(),
                    e
                ))
            })?;
        }
        if dir.exists() {
            return Err(Error::Tool(format!(
                "worktree dir already exists: {} (pass a unique run_id)",
                dir.display()
            )));
        }

        let path = dir.join("worktree");
        // Claim the run dir before `git worktree add` so a dir locked by another
        // live process is refused here rather than adopted underneath it.
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| Error::Tool(format!("create worktree dir {}: {}", dir.display(), e)))?;
        let owner_lock = match take_ownership(&dir) {
            Ok(file) => file,
            Err(error) => {
                let _ = std::fs::remove_dir(&dir);
                return Err(error);
            }
        };
        let path_str = path.to_string_lossy().to_string();
        let out = run_git_raw(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                path_str.as_str(),
                base_revision.as_str(),
            ],
        )
        .await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            drop(owner_lock);
            let _ = std::fs::remove_file(dir.join(OWNER_LOCK_FILE));
            let _ = std::fs::remove_dir(&dir);
            return Err(Error::Tool(format!(
                "git worktree add failed for run {}: {}",
                run_id, stderr
            )));
        }

        Ok(Worktree {
            path,
            base_revision,
            source_repo: repo.to_path_buf(),
            owner_lock: Some(owner_lock),
            disposed: false,
        })
    }

    /// Adopt an existing worktree directory — the resume path: a child
    /// session's declared root may still be on disk (same gateway process,
    /// worktree never disposed), and reusing it preserves the child's
    /// uncommitted edits. Containment-checked against [`worktrees_root`] so a
    /// stale metadata key can't point the runner at an arbitrary directory;
    /// `base_revision` reads the adopted worktree's HEAD (informational, for
    /// diffing). Fails loud (missing path, outside the root, unreadable
    /// HEAD) — the caller falls back to a fresh worktree.
    pub async fn attach(repo: &Path, path: &Path) -> Result<Worktree> {
        let canonical_root = worktrees_root().canonicalize().map_err(|e| {
            Error::Tool(format!(
                "worktrees root {} is not accessible: {}",
                worktrees_root().display(),
                e
            ))
        })?;
        let canonical = path
            .canonicalize()
            .map_err(|e| Error::Tool(format!("cannot adopt worktree {}: {}", path.display(), e)))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(Error::Tool(format!(
                "cannot adopt worktree {}: outside the central worktrees root {}",
                canonical.display(),
                canonical_root.display()
            )));
        }
        let base_revision = current_head(&canonical).await?;
        // Same ownership claim as `create`: adopting a run dir another live
        // process already holds would put two runs in one checkout.
        let run_dir = canonical.parent().ok_or_else(|| {
            Error::Tool(format!(
                "cannot adopt worktree {}: no parent run dir",
                canonical.display()
            ))
        })?;
        let owner_lock = take_ownership(run_dir)?;
        Ok(Worktree {
            path: canonical,
            base_revision,
            source_repo: repo.to_path_buf(),
            owner_lock: Some(owner_lock),
            disposed: false,
        })
    }

    /// Create a detached worktree like [`Worktree::create`], then carry the
    /// source repo's uncommitted changes (staged, unstaged, and untracked
    /// tracked-repo files, plus deletions) into it.
    ///
    /// `git worktree add` checks out committed state only, so a plan document
    /// drafted but not yet committed is invisible to the worktree's occupant —
    /// a child told to build "per docs/GAME_PLAN.md" literally cannot read it.
    /// This copies the working tree's delta on top of the fresh checkout.
    ///
    /// Best-effort by design: a `git status` failure or an unreadable file
    /// logs a warning and yields an empty/partial [`CarriedChanges`] rather
    /// than failing the worktree — degraded isolation beats a dead run. Files
    /// under `.oxagent/` (OxAgent's generated-artifact convention) are never
    /// carried; the carry is bounded ([`MAX_CARRY_FILES`],
    /// [`MAX_CARRY_BYTES`]) so a pathological working tree cannot stall a
    /// wave.
    pub async fn create_carrying_local_changes(
        repo: &Path,
        run_id: &str,
        base: Option<&str>,
    ) -> Result<(Worktree, CarriedChanges)> {
        let worktree = Self::create(repo, run_id, base).await?;
        let carried = match carry_local_changes(repo, &worktree.path).await {
            Ok(carried) => carried,
            Err(error) => {
                tracing::warn!(
                    "could not enumerate uncommitted changes for swarm worktree {}: {}",
                    worktree.path.display(),
                    error
                );
                CarriedChanges::default()
            }
        };
        Ok((worktree, carried))
    }

    /// Remove this worktree and clean up its parent directory.
    ///
    /// Best-effort: returns `Ok(())` if the worktree is already gone (e.g. a
    /// previous dispose ran, or the dir was removed out of band). Errors only
    /// if `git worktree remove` fails for a reason other than "not found".
    /// Logs failures via `tracing` rather than surfacing them, so callers can
    /// drop worktrees in cleanup paths without poisoning the result.
    ///
    /// Consumes `self` so a disposed worktree can't be reused.
    pub async fn dispose(mut self) -> Result<()> {
        let path_str = self.path.to_string_lossy().to_string();
        // --force: discard changes the worker may have made. The changes are
        // captured elsewhere (flight receipt, cherry-pick) before dispose.
        let out = run_git_raw(
            &self.source_repo,
            &["worktree", "remove", "--force", path_str.as_str()],
        )
        .await;
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                if !stderr.contains("not a working tree")
                    && !stderr.contains("does not exist")
                    && !self.path.as_os_str().is_empty()
                {
                    tracing::warn!(
                        "git worktree remove --force {} failed: {}",
                        self.path.display(),
                        stderr
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    "git worktree remove --force {} failed to spawn: {}",
                    self.path.display(),
                    e
                );
            }
        }

        // Release the ownership claim, then clean up the per-run dir
        // (worktrees/<run_id>/) if it's now empty. Idempotent — ignore "not
        // empty" (another worktree for this run might still exist).
        self.disposed = true;
        self.release_ownership();

        Ok(())
    }

    /// Drop the ownership claim and remove the per-run dir once the worktree
    /// itself is gone. The lock handle closes first: while it is open the dir
    /// is never empty, and a dir left holding a stale lock file is exactly what
    /// the next startup sweep would have to reason about.
    fn release_ownership(&mut self) {
        if self.owner_lock.take().is_none() {
            return;
        }
        let Some(parent) = self.path.parent() else {
            return;
        };
        let _ = std::fs::remove_file(parent.join(OWNER_LOCK_FILE));
        let _ = std::fs::remove_dir(parent);
    }

    /// Hand the checkout over without tearing it down — the
    /// `[swarm] preserve_worktrees` debugging path. The ownership claim is
    /// released so a later resume can adopt the dir and the startup sweep's age
    /// floor governs it instead of the dir looking live forever; the `Drop`
    /// leak guard is disarmed, or it would delete what the setting asks to keep.
    pub fn preserve(mut self) {
        self.release_ownership();
        self.disposed = true;
    }

    /// Test-only: hand the checkout over as if this process had exited — the
    /// lock closes, the dir stays, and this handle stops tearing anything down.
    #[cfg(test)]
    pub(crate) fn yield_ownership_for_test(&mut self) {
        self.owner_lock = None;
        self.disposed = true;
    }

    /// Synchronous best-effort teardown used by [`Drop`]. Mirrors the
    /// successful path of [`dispose`] without awaiting: `git worktree remove
    /// --force` plus parent-dir cleanup. Failures are logged, never surfaced
    /// — a panic or early-`?` return that drops a `Worktree` must not leak the
    /// worktree dir or its git admin entry.
    fn drop_worktree(path: &Path, source_repo: &Path) {
        let path_str = path.to_string_lossy().to_string();
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(source_repo)
            .args(["worktree", "remove", "--force", path_str.as_str()])
            .output();
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                if !stderr.contains("not a working tree")
                    && !stderr.contains("does not exist")
                    && !path.as_os_str().is_empty()
                {
                    tracing::warn!(
                        "Drop: git worktree remove --force {} failed: {}",
                        path.display(),
                        stderr
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Drop: git worktree remove --force {} failed to spawn: {}",
                    path.display(),
                    e
                );
            }
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// a `Worktree` dropped without an explicit [`Worktree::dispose`]
/// (an early `?` return, a panic, or a cancelled task) still tears itself down.
/// The async [`Worktree::dispose`] remains the preferred path (it can await git
/// and surface nothing), but `Drop` is the leak guard that runs unconditionally.
impl Drop for Worktree {
    fn drop(&mut self) {
        // `dispose` already tore the dir down.
        if self.disposed {
            return;
        }
        // Otherwise this is the leak guard: release the lock first so the run
        // dir is removable, then tear down the checkout.
        self.release_ownership();
        Worktree::drop_worktree(&self.path, &self.source_repo);
    }
}

/// What [`Worktree::create_carrying_local_changes`] materialized into the
/// fresh worktree: the working-tree delta of the source repo, as copied-file
/// and deleted-file path lists (repo-relative).
#[derive(Debug, Default, Clone)]
pub struct CarriedChanges {
    pub copied: Vec<String>,
    pub deleted: Vec<String>,
    /// The working tree exceeded the carry bounds; everything past the cap
    /// was left out (the worktree still has clean HEAD content for it).
    pub truncated: bool,
}

impl CarriedChanges {
    pub fn is_empty(&self) -> bool {
        self.copied.is_empty() && self.deleted.is_empty()
    }
}

/// Carry bounds: uncommitted changes beyond 200 files or 5 MiB total are
/// skipped (with `truncated` set) — a working tree carrying that much dirt is
/// not a "small plan doc" scenario, and copying it into N concurrent children
/// multiplies the cost.
const MAX_CARRY_FILES: usize = 200;
const MAX_CARRY_BYTES: u64 = 5 * 1024 * 1024;

/// Copy the source repo's uncommitted tracked-file delta into the worktree.
/// See [`Worktree::create_carrying_local_changes`].
async fn carry_local_changes(repo: &Path, worktree: &Path) -> Result<CarriedChanges> {
    let out = run_git_raw(
        repo,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
    .await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Tool(format!("git status failed: {stderr}")));
    }
    // -z: entries are NUL-separated and paths are never quoted. A rename
    // entry is `XY <new>\0<old>\0` — the old path rides the NEXT field, so
    // parse pairwise: a leftover "rename source" becomes a plain deletion.
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());

    let mut carried = CarriedChanges::default();
    let mut total_bytes: u64 = 0;

    while let Some(field) = fields.next() {
        // XY status is two bytes + one space; anything shorter is malformed.
        if field.len() < 4 {
            continue;
        }
        let status = &field[..2];
        let path = field[3..].to_string();
        // R (rename) and C (copy) carry the source path as the NEXT field —
        // consume it either way so parsing stays aligned.
        let is_rename = status.contains('R');
        let moved_from = if is_rename || status.contains('C') {
            fields.next().map(str::to_string)
        } else {
            None
        };

        // Generated artifacts stay behind — the workspace convention is that
        // `.oxagent/` is OxAgent's scratch space, never project content.
        if path.starts_with(".oxagent/") {
            continue;
        }

        // A deletion (or the old half of a rename): the file is gone from the
        // source working tree, so it must be gone from the worktree. A copy's
        // source still exists, so it is left alone.
        if status.contains('D') {
            let target = worktree.join(&path);
            if target.exists() {
                let _ = tokio::fs::remove_file(&target).await;
            }
            carried.deleted.push(path);
            continue;
        }
        if let (true, Some(old)) = (is_rename, moved_from) {
            let target = worktree.join(&old);
            if target.exists() {
                let _ = tokio::fs::remove_file(&target).await;
            }
            carried.deleted.push(old);
        }

        let source = repo.join(&path);
        let Ok(meta) = tokio::fs::metadata(&source).await else {
            continue; // deleted-but-not-yet-status'd, or a permission hole
        };
        if !meta.is_file() {
            continue; // never mkdir an untracked directory into the worktree
        }
        if carried.copied.len() >= MAX_CARRY_FILES || total_bytes + meta.len() > MAX_CARRY_BYTES {
            carried.truncated = true;
            break;
        }
        let dest = worktree.join(&path);
        if let Some(parent) = dest.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        match tokio::fs::copy(&source, &dest).await {
            Ok(n) => {
                total_bytes += n;
                carried.copied.push(path);
            }
            Err(e) => tracing::warn!("worktree carry: could not copy {}: {}", path, e),
        }
    }
    Ok(carried)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;
    use crate::test_support::with_temp_data_dir;

    #[tokio::test]
    async fn create_and_dispose_round_trip() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let head = current_head(repo).await.unwrap();

            let wt = Worktree::create(repo, "test-round-trip", None)
                .await
                .unwrap();
            assert_eq!(wt.base_revision, head);
            assert!(wt.path.is_dir());
            assert!(wt.path.join("README.md").exists());

            // The worktree shares the source repo's HEAD content.
            let readme = tokio::fs::read_to_string(wt.path.join("README.md"))
                .await
                .unwrap();
            assert_eq!(readme, "hello\n");

            let wt_path = wt.path.clone();
            wt.dispose().await.unwrap();
            assert!(
                !wt_path.exists(),
                "worktree dir should be gone after dispose"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn attach_adopts_a_live_worktree_and_rejects_foreign_paths() {
        // The resume path's container: adopting an existing worktree preserves
        // its uncommitted edits (that is the whole point of reuse), resolves
        // HEAD as the base revision, and refuses paths outside the central
        // worktrees root — a stale metadata key must not point the runner at
        // an arbitrary directory.
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let mut wt = Worktree::create(repo, "test-attach", None).await.unwrap();
            // Uncommitted edit the resume must keep.
            std::fs::write(wt.path.join("notes.md"), "mid-task work\n").unwrap();
            // The resume path adopts a worktree whose creator is gone: the
            // ownership lock closes when that process exits, which is what
            // makes the dir adoptable at all.
            wt.yield_ownership_for_test();

            let adopted = Worktree::attach(repo, &wt.path).await.unwrap();
            assert_eq!(adopted.path, wt.path.canonicalize().unwrap());
            assert!(adopted
                .base_revision
                .starts_with(|c: char| c.is_ascii_hexdigit()));
            assert!(
                adopted.path.join("notes.md").exists(),
                "adopting must not touch the worktree's contents"
            );

            // Outside the central root: rejected.
            let foreign = Worktree::attach(repo, repo).await;
            assert!(foreign.is_err(), "the source repo is not adoptable");

            // Missing path: rejected.
            let missing = Worktree::attach(repo, &worktrees_root().join("swarm-nope")).await;
            assert!(missing.is_err(), "a vanished worktree is not adoptable");
        })
        .await;
    }

    #[tokio::test]
    async fn create_refuses_duplicate_run_id() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "test-dup", None).await.unwrap();
            // Second create with same run_id must fail.
            let err = Worktree::create(repo, "test-dup", None).await;
            assert!(err.is_err(), "expected duplicate run_id to be rejected");
            wt.dispose().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn create_from_explicit_base() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            // Make a second commit so HEAD differs from the first.
            std::fs::write(repo.join("second.txt"), "v2\n").unwrap();
            std::process::Command::new("git")
                .args(["add", "-A"])
                .current_dir(repo)
                .output()
                .unwrap();
            std::process::Command::new("git")
                .args(["commit", "-q", "-m", "second"])
                .current_dir(repo)
                .output()
                .unwrap();
            let head = current_head(repo).await.unwrap();
            let first = crate::run_git(repo, &["rev-parse", "HEAD~1"])
                .await
                .unwrap();
            let first = first.trim().to_string();
            assert_ne!(head, first);

            // Worktree at HEAD~1 should not contain second.txt.
            let wt = Worktree::create(repo, "test-base", Some(&first))
                .await
                .unwrap();
            assert_eq!(wt.base_revision, first);
            assert!(!wt.path.join("second.txt").exists());
            wt.dispose().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn dispose_is_idempotent_when_dir_already_gone() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "test-idempotent", None)
                .await
                .unwrap();
            let path = wt.path.clone();
            wt.dispose().await.unwrap();
            assert!(!path.exists());

            // dispose again on a fresh Worktree pointing at the now-gone path
            // should still succeed (not found is not an error here).
            let wt2 = Worktree {
                path: path.clone(),
                base_revision: String::new(),
                source_repo: repo.to_path_buf(),
                owner_lock: None,
                disposed: false,
            };
            let res = wt2.dispose().await;
            assert!(res.is_ok(), "dispose of already-gone worktree should be Ok");
        })
        .await;
    }

    /// `[swarm] preserve_worktrees` must leave the checkout on disk: the drop
    /// guard must not undo the setting, or a debugging run keeps nothing.
    #[tokio::test]
    async fn preserve_leaves_the_checkout_and_releases_the_claim() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "test-preserve", None).await.unwrap();
            let path = wt.path.clone();
            let run_dir = path.parent().unwrap().to_path_buf();

            wt.preserve();

            assert!(path.is_dir(), "a preserved worktree stays on disk");
            assert!(
                !run_dir.join(OWNER_LOCK_FILE).exists(),
                "the claim is released so a resume can adopt the dir"
            );
            std::fs::write(path.join("kept.txt"), "kept\n").unwrap();
        })
        .await;
    }

    /// The H1 scenario: local changes that were never committed — a drafted
    /// plan doc, an edit to a tracked file, a nested untracked directory —
    /// must all be visible in the child's worktree, since the child plans
    /// against the workspace as the operator left it.
    #[tokio::test]
    async fn carrying_local_changes_copies_uncommitted_files() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            // The H1 scenario: a plan doc drafted but never committed (plus an
            // uncommitted tracked-file edit and a nested untracked dir) must
            // be visible in the child's worktree.
            std::fs::create_dir_all(repo.join("docs")).unwrap();
            std::fs::write(repo.join("docs/GAME_PLAN.md"), "build the thing\n").unwrap();
            std::fs::write(repo.join("README.md"), "dirty\n").unwrap();
            std::fs::create_dir_all(repo.join("src/new")).unwrap();
            std::fs::write(repo.join("src/new/module.rs"), "fn main() {}\n").unwrap();

            let (wt, carried) = Worktree::create_carrying_local_changes(repo, "test-carry", None)
                .await
                .unwrap();
            assert!(carried.copied.contains(&"docs/GAME_PLAN.md".to_string()));
            assert!(carried.copied.contains(&"README.md".to_string()));
            assert!(carried.copied.contains(&"src/new/module.rs".to_string()));
            assert!(!carried.truncated);

            // Committed base content survives; uncommitted content rode along.
            let readme = tokio::fs::read_to_string(wt.path.join("README.md"))
                .await
                .unwrap();
            assert_eq!(readme, "dirty\n");
            let plan = tokio::fs::read_to_string(wt.path.join("docs/GAME_PLAN.md"))
                .await
                .unwrap();
            assert_eq!(plan, "build the thing\n");
            assert!(wt.path.join("src/new/module.rs").is_file());
            wt.dispose().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn carrying_local_changes_applies_deletions_and_skips_oxmark() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            // Uncommitted tracked-file deletion + a generated-artifact file
            // that must never be carried.
            std::fs::remove_file(repo.join("README.md")).unwrap();
            std::fs::create_dir_all(repo.join(".oxagent/cache")).unwrap();
            std::fs::write(repo.join(".oxagent/cache/blob.bin"), "generated\n").unwrap();

            let (wt, carried) =
                Worktree::create_carrying_local_changes(repo, "test-carry-del", None)
                    .await
                    .unwrap();
            assert!(carried.deleted.contains(&"README.md".to_string()));
            assert!(!wt.path.join("README.md").exists());
            assert!(
                !carried.copied.iter().any(|p| p.starts_with(".oxagent/")),
                "generated artifacts must not be carried"
            );
            assert!(!wt.path.join(".oxagent/cache/blob.bin").exists());
            wt.dispose().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn carrying_local_changes_on_a_clean_repo_carries_nothing() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let (wt, carried) =
                Worktree::create_carrying_local_changes(repo, "test-carry-clean", None)
                    .await
                    .unwrap();
            assert!(carried.is_empty());
            assert!(wt.path.join("README.md").exists());
            wt.dispose().await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn dropped_without_dispose_cleans_up_worktree_and_admin_entry() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "test-drop", None).await.unwrap();
            let path = wt.path.clone();
            // The admin entry name is the basename of the worktree path.
            let admin_dir = repo.join(".git").join("worktrees").join("worktree");

            assert!(path.is_dir(), "sanity: worktree dir exists");
            assert!(admin_dir.exists(), "sanity: git admin entry exists");

            // Simulate a panic / early-`?` path: the Worktree is dropped
            // without dispose ever being called.
            drop(wt);

            assert!(!path.exists(), "worktree dir must be gone after drop");
            assert!(
                !admin_dir.exists(),
                "git admin entry must be gone after drop"
            );
            // `git worktree list` must no longer mention the removed worktree.
            let list = crate::run_git(repo, &["worktree", "list"]).await.unwrap();
            assert!(
                !list.contains("test-drop"),
                "removed worktree must not appear in `git worktree list`: {list}"
            );
        })
        .await;
    }
}
