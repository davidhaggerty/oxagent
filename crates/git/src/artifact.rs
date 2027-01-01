//! Durable worktree change capture — host-owned artifact creation.
//!
//! When a `workspace_write` swarm child finishes, the host (not the model)
//! captures the child's worktree changes into a commit + durable ref so the
//! changes survive worktree disposal. The operator can later review the diff
//! and explicitly apply (cherry-pick) or discard it.
//!
//! The ref lives under `refs/oxagent/swarm/<swarm_run_id>/<child_index>` on the
//! source repo. Git worktrees share the source repo's object database, so the
//! commit is already reachable from the source repo — the ref just prevents
//! garbage collection after the worktree is removed.

use std::path::Path;

use shared::error::{Error, Result};

use crate::{current_head, dirty_files, run_git, run_git_raw, safe_component};

/// Upper bound on the captured diff. Diffs larger than this are truncated with
/// a marker so the receipt stays usable; the full patch remains reconstructable
/// from `base_revision` + the durable ref. Matches the benchmark crate's limit.
const MAX_DIFF_BYTES: usize = 512 * 1024;

/// The OxAgent identity stamped on host-authored commits. Detached worktrees
/// don't inherit the user's git config reliably, so we set it explicitly per
/// command to avoid "Author identity unknown" failures.
const COMMIT_EMAIL: &str = "oxagent@local";
const COMMIT_NAME: &str = "OxAgent Swarm";

/// Outcome of [`capture_worktree_artifact`].
#[derive(Debug, Clone)]
pub struct WorktreeArtifact {
    /// The commit the worktree was originally checked out from.
    pub base_revision: String,
    /// The new HEAD after staging + committing the child's changes.
    pub head_revision: String,
    /// The commit SHA of the host-authored commit. Used as the cherry-pick
    /// target when the operator applies the artifact.
    pub commit_sha: String,
    /// The full ref name (`refs/oxagent/swarm/<run_id>/<child>`) that keeps the
    /// commit reachable after worktree disposal.
    pub ref_name: String,
    /// The full `git diff HEAD` (base → child changes), truncated at 512 KiB.
    /// `None` when there were no changes (status is then `NoChanges`).
    pub diff: Option<String>,
    /// Whether the diff was truncated.
    pub diff_truncated: bool,
    /// Workspace-relative paths of changed files.
    pub changed_files: Vec<String>,
    /// Total lines added across all changed files.
    pub insertions: usize,
    /// Total lines removed across all changed files.
    pub deletions: usize,
    /// Whether a commit + ref were created (`Captured`) or the worktree had no
    /// changes (`NoChanges`).
    pub status: ArtifactStatus,
}

/// Whether the capture produced a commit/ref or found no changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactStatus {
    /// Changes were staged, committed, and a durable ref was created.
    Captured,
    /// The worktree was clean — no commit or ref was created. The child
    /// succeeded but produced no diff to review.
    NoChanges,
}

/// Build the durable ref name for a swarm child. The ref lives under
/// `refs/oxagent/swarm/` on the source repo so the commit survives worktree
/// disposal. Public so the swarm orchestrator can construct the expected ref
/// name to validate a child's commit belongs to the run before cherry-picking.
pub fn ref_name(swarm_run_id: &str, child_index: usize) -> String {
    format!(
        "refs/oxagent/swarm/{}/{}",
        safe_component(swarm_run_id),
        child_index
    )
}

/// Build-output globs that are never source and should never be captured in a
/// swarm child's commit. A child running `python3 -m unittest` writes
/// `__pycache__/*.pyc`; `cargo` writes `target/`; `npm` writes `node_modules/`.
/// When two children each produce the same generated path (e.g. both compile
/// `math_utils/__init__.cpython-314.pyc`), their commits collide on sequential
/// cherry-pick — even though their *source* is disjoint. `.gitignore` would
/// prevent this, but a repo that omits it shouldn't silently break swarm apply.
/// This filter unstages them after `git add -A` so the captured commit carries
/// only real changes. Conservative: only paths that are unambiguously generated.
///
/// `.oxagent` is here for a different reason: it is OxAgent's own harness state
/// inside the workspace (the continuous-checkpoint shadow repo at
/// `.oxagent/checkpoints-git`, spool files, project memory). `git add -A` records
/// the shadow repo as a gitlink (mode 160000) whose commit dies with the
/// worktree — capturing it would both pollute every artifact diff and plant a
/// dangling gitlink in the user's workspace on apply. The shadow repo's own
/// exclude block already ignores `.oxagent/`; capture must agree.
pub const BUILD_ARTIFACT_GLOBS: &[&str] = &[
    "__pycache__",
    "*.pyc",
    "*.pyo",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".gradle",
    "*.egg-info",
    ".DS_Store",
    ".oxagent",
];

/// Whether a plain workspace-relative path is excluded from swarm artifact
/// capture (build outputs + `.oxagent` harness state). Public so the swarm
/// result builder can filter its changed-file snapshot with the exact same
/// predicate the capture path uses — the two lists must not drift.
///
/// Takes a bare path (what `dirty_files` yields), NOT a `git status
/// --porcelain` line: the old porcelain-line variant fed bare paths by its
/// only caller trimmed the whole space-less string to empty and matched
/// nothing, silently disabling the exclusion on the capture path (R23,
///).
pub fn is_capture_excluded_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    // Normalize to forward slashes for the glob check.
    let normalized = path.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or(normalized.as_str());
    BUILD_ARTIFACT_GLOBS.iter().any(|glob| {
        if let Some(stripped) = glob.strip_prefix("*.") {
            file_name
                .rsplit('.')
                .next()
                .map(|ext| ext == stripped)
                .unwrap_or(false)
                && file_name.contains('.')
        } else {
            // Directory/base-name match: hits `foo/__pycache__/x` and `target/...`
            normalized.split('/').any(|segment| segment == *glob)
        }
    })
}

/// Stage source changes without traversing checkpoint state. A nested
/// checkpoint repository may still lack its first commit, in which case
/// even a temporary `git add -A` fails before the reset can exclude it.
pub async fn stage_all_filtered(worktree: &Path) -> Result<()> {
    stage_for_capture(worktree, false).await
}

async fn stage_for_capture(worktree: &Path, intent_only: bool) -> Result<()> {
    let mut args = vec!["add", "-A"];
    if intent_only {
        args.push("--intent-to-add");
    }
    args.extend([
        "--",
        ".",
        ":(exclude,glob)**/.oxagent",
        ":(exclude,glob)**/.oxagent/**",
    ]);
    let staged = run_git(worktree, &args).await;
    // Also clear excluded paths already staged by the child.
    unstage_excluded_paths(worktree).await;
    staged.map(|_| ())
}

/// Unstage the capture-excluded paths (build outputs + `.oxagent` harness
/// state) from the index without touching the working tree. Best-effort:
/// `git reset` returns non-zero when none of the pathspecs match anything,
/// which is common (a child with no artifacts) — a no-op reset leaves the
/// index exactly as produced for the non-excluded paths.
///
/// Each glob becomes `:(glob)` pathspecs — a recursive `**/<glob>/**` for
/// directory globs (`__pycache__`, `target`, …) and `**/*.<ext>` for
/// extension globs (`*.pyc`, `*.pyo`). The recursive `**/` prefix is required:
/// a bare `__pycache__/**` matches only at the repo root, not nested dirs.
async fn unstage_excluded_paths(worktree: &Path) {
    let pathspecs: Vec<String> = BUILD_ARTIFACT_GLOBS
        .iter()
        .flat_map(|glob| {
            if let Some(ext) = glob.strip_prefix("*.") {
                vec![format!(":(glob)**/*.{ext}")]
            } else {
                vec![format!(":(glob)**/{glob}/**"), format!(":(glob){glob}/**")]
            }
        })
        .collect();
    let arg_refs: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
    let mut args: Vec<&str> = Vec::with_capacity(3 + arg_refs.len());
    args.push("reset");
    args.push("-q");
    args.push("--");
    args.extend(arg_refs.iter().copied());
    let _ = run_git_raw(worktree, &args).await;
}

/// Create a commit with all staged changes on the detached HEAD. Uses the
/// OxAgent swarm identity explicitly (via `-c` flags) so it works on worktrees
/// that don't inherit the user's git config. Returns the new commit SHA.
///
/// Errors if there are no staged changes — check [`repo_is_clean`] first, or
/// use [`capture_worktree_artifact`] which handles the no-changes case.
pub async fn commit_all(worktree: &Path, message: &str) -> Result<String> {
    // -c user.email/name: set identity for this command only, so it works on
    // worktrees that don't inherit the user's global config.
    // --allow-empty=false: refuse to create an empty commit (the caller should
    // check for no changes). We don't pass --allow-empty.
    let out = run_git_raw(
        worktree,
        &[
            "-c",
            &format!("user.email={COMMIT_EMAIL}"),
            "-c",
            &format!("user.name={COMMIT_NAME}"),
            "commit",
            "-m",
            message,
        ],
    )
    .await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // "nothing to commit" is an expected outcome — surface it as a clear
        // error the caller can match on rather than a generic tool failure.
        if stderr.contains("nothing to commit") || stderr.contains("no changes added") {
            return Err(Error::Tool(
                "commit_all: no staged changes to commit".to_string(),
            ));
        }
        return Err(Error::Tool(format!(
            "git commit failed in {}: {}",
            worktree.display(),
            stderr
        )));
    }
    let sha = run_git(worktree, &["rev-parse", "HEAD"]).await?;
    Ok(sha.trim().to_string())
}

/// Create or update a ref pointing at `commit`. The ref makes the commit
/// reachable from the source repo after the worktree is disposed, preventing
/// garbage collection.
pub async fn create_ref(repo: &Path, ref_name: &str, commit: &str) -> Result<()> {
    run_git(repo, &["update-ref", ref_name, commit]).await?;
    Ok(())
}

/// Resolve a ref to the commit SHA it points at. Returns the trimmed SHA, or an
/// error if the ref doesn't exist or git fails. Used by the swarm apply path to
/// resolve a child's commit from its (validated) ref name rather than trusting
/// a client-supplied SHA — the orchestrator builds the ref name from the run
/// id + child index, so the resolved commit is provably the run's own capture.
pub async fn commit_at_ref(repo: &Path, ref_name: &str) -> Result<String> {
    let out = run_git_raw(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{ref_name}^{{commit}}"),
        ],
    )
    .await?;
    if !out.status.success() {
        return Err(Error::Tool(format!(
            "ref {ref_name} does not exist or could not be resolved"
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Delete a ref. Used after a successful apply or confirmed discard so the
/// ref doesn't linger forever. Best-effort: a missing ref is not an error.
pub async fn delete_ref(repo: &Path, ref_name: &str) -> Result<()> {
    let out = run_git_raw(repo, &["update-ref", "-d", ref_name]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // A missing ref is fine — the caller may be re-discarding or the ref
        // was already cleaned up.
        if stderr.contains("not found") || stderr.contains("cannot lock") {
            return Ok(());
        }
        return Err(Error::Tool(format!(
            "git update-ref -d {} failed: {}",
            ref_name, stderr
        )));
    }
    Ok(())
}

/// Stage, commit, create a durable ref, read the diff, and return the summary.
///
/// This is the host-owned capture step that runs between the child's
/// trajectory completion and [`crate::Worktree::dispose`]. It:
///
/// 1. Folds any commits the child made back onto its spawn base (soft reset,
///    tree and index untouched), so everything the child produced reads as one
///    change relative to `spawn_base` — what a single cherry-pick can replay.
/// 2. Checks if the worktree is clean (no changes). If so, returns
///    [`ArtifactStatus::NoChanges`] without creating a commit or ref.
/// 3. Stages all changes (`git add -A`).
/// 4. Creates a host-authored commit on the detached HEAD.
/// 5. Creates a durable ref (`refs/oxagent/swarm/<run_id>/<child>`) on the
///    **source repo** pointing at the commit, so it survives worktree disposal.
/// 6. Reads the full diff and stats against `spawn_base`.
///
/// The worktree is NOT disposed here — the caller disposes it after this
/// succeeds (or logs the failure and disposes anyway).
pub async fn capture_worktree_artifact(
    source_repo: &Path,
    worktree: &Path,
    spawn_base: &str,
    swarm_run_id: &str,
    child_index: usize,
) -> Result<WorktreeArtifact> {
    let base_revision = spawn_base.trim().to_string();
    if base_revision.is_empty() {
        return Err(Error::Tool(
            "swarm artifact: the worktree's spawn base revision is empty".to_string(),
        ));
    }
    // A child may commit inside its worktree — its instructions read like a
    // contributor's, and "commit your work" is a natural move. Those commits are
    // invisible to the artifact unless they are folded back onto the spawn base,
    // and `swarm_apply` cherry-picks exactly ONE commit: replaying only the
    // child's newest commit would drop its earlier ones. A soft reset moves HEAD
    // back to the base while keeping the tree and index, so the capture commit
    // below carries the child's WHOLE change relative to the base — one commit,
    // one cherry-pick, nothing stranded in a disposed worktree.
    let head_at_capture = current_head(worktree).await?;
    if head_at_capture != base_revision {
        run_git(worktree, &["reset", "--soft", &base_revision]).await?;
    }
    // Filter build artifacts from the dirty-files list: a child that only
    // produced `__pycache__/*.pyc` (no source) has nothing worth reviewing or
    // applying, and advertising those paths in the review UI is noise. This
    // also keeps the "no changes" early-out accurate for artifact-only runs.
    // A status error cannot certify a clean checkout: the caller would dispose it.
    let changed_files = dirty_files(worktree)
        .await?
        .into_iter()
        .filter(|path| !is_capture_excluded_path(path))
        .collect::<Vec<_>>();

    // No changes → no commit, no ref. The child succeeded but has nothing to
    // review or apply.
    if changed_files.is_empty() {
        return Ok(WorktreeArtifact {
            base_revision: base_revision.clone(),
            head_revision: base_revision,
            commit_sha: String::new(),
            ref_name: String::new(),
            diff: None,
            diff_truncated: false,
            changed_files: Vec::new(),
            insertions: 0,
            deletions: 0,
            status: ArtifactStatus::NoChanges,
        });
    }

    // Stage and commit on the detached HEAD. Use the filtered stager so build
    // artifacts (e.g. `__pycache__/*.pyc`, `target/`) are not captured — two
    // children producing the same generated path would otherwise collide on
    // sequential cherry-pick.
    stage_all_filtered(worktree).await?;
    let message = format!(
        "swarm child {child_index} (run {swarm_run_id})\n\nHost-authored capture of workspace_write child changes."
    );
    let commit_sha = commit_all(worktree, &message).await?;
    let head_revision = current_head(worktree).await?;

    // Create the durable ref on the SOURCE repo (not the worktree path).
    // Git worktrees share the source repo's object database, so the commit is
    // already in the source repo — the ref just makes it reachable after the
    // worktree is removed.
    let ref_name = ref_name(swarm_run_id, child_index);
    create_ref(source_repo, &ref_name, &commit_sha).await?;

    // Diff against the spawn base, not HEAD~1: a child's own commits were folded
    // onto the base above, and the capture commit is the child's whole change.
    let diff_result = read_diff_vs(worktree, &base_revision).await;
    let (diff, diff_truncated) = match diff_result {
        Ok(Some((d, t))) => (Some(d), t),
        Ok(None) => (None, false),
        Err(error) => {
            tracing::warn!(
                ?error,
                "swarm artifact: diff read failed; ref still created"
            );
            (None, false)
        }
    };
    let (insertions, deletions) = diff_stats_vs(worktree, &base_revision).await;

    Ok(WorktreeArtifact {
        base_revision,
        head_revision,
        commit_sha,
        ref_name,
        diff,
        diff_truncated,
        changed_files,
        insertions,
        deletions,
        status: ArtifactStatus::Captured,
    })
}

/// Read the diff between `base` and the current worktree state.
async fn read_diff_vs(worktree: &Path, base: &str) -> Result<Option<(String, bool)>> {
    // Stage intent-to-add for untracked files so they appear in the diff, then
    // unstage the capture-excluded paths so build outputs and `.oxagent` harness
    // State never leak into the artifact diff (R23).
    let _ = stage_for_capture(worktree, true).await;
    let diff_out = run_git_raw(worktree, &["diff", base]).await?;
    let _ = run_git_raw(worktree, &["reset", "--quiet", "--"]).await;
    if !diff_out.status.success() {
        let stderr = String::from_utf8_lossy(&diff_out.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git diff {base} failed in {}: {}",
            worktree.display(),
            stderr
        )));
    }
    let mut diff = String::from_utf8_lossy(&diff_out.stdout).to_string();
    if diff.trim().is_empty() {
        return Ok(None);
    }
    let truncated = diff.len() > MAX_DIFF_BYTES;
    if truncated {
        diff.truncate(MAX_DIFF_BYTES);
        diff.push_str("\n\n… diff truncated at ");
        diff.push_str(&MAX_DIFF_BYTES.to_string());
        diff.push_str(" bytes; reconstruct the full patch from base_revision + the durable ref");
    }
    Ok(Some((diff, truncated)))
}

/// Read `git diff --shortstat <base>` and parse insertions/deletions.
async fn diff_stats_vs(worktree: &Path, base: &str) -> (usize, usize) {
    let _ = stage_for_capture(worktree, true).await;
    let out = run_git_raw(worktree, &["diff", "--shortstat", base]).await;
    let _ = run_git_raw(worktree, &["reset", "--quiet", "--"]).await;
    let Ok(out) = out else {
        return (0, 0);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut insertions = 0;
    let mut deletions = 0;
    for part in text.split(',') {
        let part = part.trim();
        if let Some(n) = part
            .strip_suffix("insertion(+)")
            .or_else(|| part.strip_suffix("insertions(+)"))
        {
            insertions = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part
            .strip_suffix("deletion(-)")
            .or_else(|| part.strip_suffix("deletions(-)"))
        {
            deletions = n.trim().parse().unwrap_or(0);
        }
    }
    (insertions, deletions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;
    use crate::test_support::with_temp_data_dir;
    use crate::worktree::Worktree;
    #[test]
    fn is_capture_excluded_path_matches_generated_and_harness_paths() {
        // Bare workspace-relative paths — exactly what `dirty_files` yields.
        assert!(is_capture_excluded_path("pkg/__pycache__/"));
        assert!(is_capture_excluded_path(
            "pkg/__pycache__/__init__.cpython-314.pyc"
        ));
        assert!(is_capture_excluded_path("case.cpython-314.pyc"));
        assert!(is_capture_excluded_path("target/debug/app"));
        assert!(is_capture_excluded_path("node_modules/react/index.js"));
        assert!(is_capture_excluded_path("build/output.o"));
        assert!(is_capture_excluded_path(".DS_Store"));
        // `.oxagent` harness state — the continuous-checkpoint shadow repo
        // (`git add -A` records it as a mode-160000 gitlink), spool files, and
        // project memory are never source and must not be captured.
        assert!(is_capture_excluded_path(".oxagent/checkpoints-git"));
        assert!(is_capture_excluded_path(".oxagent/"));
        assert!(is_capture_excluded_path(
            ".oxagent/spool/session-1/read.txt"
        ));
        // Source files are NOT excluded — even paths that merely CONTAIN a
        // matching substring must survive.
        assert!(!is_capture_excluded_path("pkg/case.py"));
        assert!(!is_capture_excluded_path("src/main.rs"));
        assert!(!is_capture_excluded_path("tests/test_stats.py"));
        assert!(!is_capture_excluded_path("README.md"));
        assert!(!is_capture_excluded_path("oxagent-notes.md"));
        assert!(!is_capture_excluded_path("src/oxagent/main.rs"));
    }

    /// Create a nested git repo with one commit at `path` — the shape of the
    /// continuous-checkpoint shadow repo (`.oxagent/checkpoints-git`) inside a
    /// child worktree. The commit is what makes `git add -A` record the
    /// directory as a mode-160000 gitlink.
    fn init_shadow_repo(path: &std::path::Path) {
        std::fs::create_dir_all(path).unwrap();
        for args in [
            vec!["init".to_string(), "-q".to_string()],
            vec![
                "config".to_string(),
                "user.email".to_string(),
                "t@t".to_string(),
            ],
            vec![
                "config".to_string(),
                "user.name".to_string(),
                "t".to_string(),
            ],
        ] {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            std::process::Command::new("git")
                .args(refs)
                .current_dir(path)
                .output()
                .unwrap();
        }
        std::fs::write(path.join("HEAD.shadow"), "checkpoint\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(path)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "checkpoint"])
            .current_dir(path)
            .output()
            .unwrap();
    }

    #[tokio::test]
    async fn capture_captures_changes_and_creates_ref() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-capture", None).await.unwrap();

            // Make a change in the worktree.
            tokio::fs::write(wt.path.join("new_file.rs"), "fn main() {}\n")
                .await
                .unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-test-capture", 1)
                    .await
                    .unwrap();

            assert_eq!(artifact.status, ArtifactStatus::Captured);
            assert!(!artifact.commit_sha.is_empty());
            assert!(!artifact.ref_name.is_empty());
            assert!(artifact.ref_name.contains("run-test-capture"));
            assert!(artifact.ref_name.contains("1"));
            assert!(artifact.changed_files.contains(&"new_file.rs".to_string()));
            assert!(artifact.insertions > 0);
            // The diff contains the new file.
            assert!(artifact.diff.as_ref().unwrap().contains("fn main()"));
        })
        .await;
    }

    /// A write child may commit inside its own worktree — its instructions read
    /// like a contributor's, and landing work is the natural move. Those commits
    /// must still reach the artifact: capture reported `no_changes` for a clean
    /// tree and the operator had to redo two children's edits by hand (live
    /// rust_vst wave, 2026-11-29). The child's commits are folded onto the spawn
    /// base, so the capture commit is ONE commit carrying the whole change —
    /// what `swarm_apply`'s single cherry-pick can replay.
    #[tokio::test]
    async fn a_childs_own_commit_is_captured_instead_of_reported_as_no_changes() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "test-child-commit", None)
                .await
                .unwrap();

            // Two commits the child made itself, then a further uncommitted edit.
            tokio::fs::write(wt.path.join("one.rs"), "fn one() {}\n")
                .await
                .unwrap();
            stage_all_filtered(&wt.path).await.unwrap();
            commit_all(&wt.path, "child: first file").await.unwrap();
            tokio::fs::write(wt.path.join("two.rs"), "fn two() {}\n")
                .await
                .unwrap();
            stage_all_filtered(&wt.path).await.unwrap();
            commit_all(&wt.path, "child: second file").await.unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-child-commit", 1)
                    .await
                    .unwrap();

            assert_eq!(
                artifact.status,
                ArtifactStatus::Captured,
                "committed work is still work to apply"
            );
            assert_eq!(artifact.base_revision, wt.base_revision);
            assert!(
                artifact.changed_files.contains(&"one.rs".to_string()),
                "{:?}",
                artifact.changed_files
            );
            assert!(
                artifact.changed_files.contains(&"two.rs".to_string()),
                "{:?}",
                artifact.changed_files
            );
            // One commit, parented on the spawn base — not the child's newest
            // commit parented on the child's earlier one.
            let parent = std::process::Command::new("git")
                .args(["rev-parse", &format!("{}^", artifact.commit_sha)])
                .current_dir(repo)
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&parent.stdout).trim(),
                wt.base_revision
            );
            let diff = artifact.diff.unwrap_or_default();
            assert!(diff.contains("fn one()"), "{diff}");
            assert!(diff.contains("fn two()"), "{diff}");
        })
        .await;
    }

    #[tokio::test]
    async fn capture_returns_no_changes_for_clean_worktree() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-no-changes", None)
                .await
                .unwrap();

            // No changes made.
            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-no-changes", 1)
                    .await
                    .unwrap();

            assert_eq!(artifact.status, ArtifactStatus::NoChanges);
            assert!(artifact.commit_sha.is_empty());
            assert!(artifact.ref_name.is_empty());
            assert!(artifact.diff.is_none());
        })
        .await;
    }

    /// R23: a swarm child's continuous-checkpoint shadow repo lives
    /// at `.oxagent/checkpoints-git` inside its worktree. A nested git repo is
    /// recorded by `git add -A` as a mode-160000 gitlink whose commit dies with
    /// the worktree — capturing it polluted every artifact diff and planted a
    /// dangling gitlink in the user's workspace on apply. Capture must exclude
    /// all `.oxagent` state, and a child that produced ONLY harness state is a
    /// truthful NoChanges, not a garbage commit.
    #[tokio::test]
    async fn capture_excludes_oxmark_harness_state() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-oxagent-exclude", None)
                .await
                .unwrap();

            // Reproduce the live shape: a nested git repo where the checkpoint
            // shadow repo lives, plus the child's real write.
            init_shadow_repo(&wt.path.join(".oxagent").join("checkpoints-git"));
            tokio::fs::write(wt.path.join("note.txt"), "child work\n")
                .await
                .unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-oxagent", 1)
                    .await
                    .unwrap();

            assert_eq!(artifact.status, ArtifactStatus::Captured);
            assert_eq!(artifact.changed_files, vec!["note.txt".to_string()]);
            let diff = artifact.diff.unwrap();
            assert!(diff.contains("note.txt"));
            assert!(!diff.contains(".oxagent"));

            // The committed tree carries only the real change — no gitlink.
            let tree = std::process::Command::new("git")
                .args(["ls-tree", "-r", "--name-only", &artifact.commit_sha])
                .current_dir(repo)
                .output()
                .unwrap();
            let names = String::from_utf8_lossy(&tree.stdout).to_string();
            assert!(names.contains("note.txt"));
            assert!(!names.contains(".oxagent"));
        })
        .await;
    }

    #[tokio::test]
    async fn capture_skips_an_unborn_checkpoint_repo_before_staging() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();
            let wt = Worktree::create(repo, "unborn-checkpoint", None)
                .await
                .unwrap();
            // Git refuses to stage a nested repository without a HEAD.
            let shadow = wt.path.join(".oxagent").join("checkpoints-git");
            std::fs::create_dir_all(&shadow).unwrap();
            run_git(&shadow, &["init", "-q"]).await.unwrap();
            std::fs::write(wt.path.join("child.txt"), "salvaged work\n").unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "stopped", 1)
                    .await
                    .unwrap();
            assert_eq!(artifact.status, ArtifactStatus::Captured);
            let tree = run_git(repo, &["ls-tree", "-r", "--name-only", &artifact.ref_name])
                .await
                .unwrap();
            assert!(!tree.contains(".oxagent"));
            assert!(tree.lines().any(|p| p == "child.txt"));
        })
        .await;
    }

    /// The harness-state-only twin of the test above: `.oxagent` noise alone
    /// must not produce a captured artifact at all.
    #[tokio::test]
    async fn capture_reports_no_changes_for_oxmark_only_worktree() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-oxagent-only", None)
                .await
                .unwrap();

            let shadow = wt.path.join(".oxagent").join("checkpoints-git");
            init_shadow_repo(&shadow);

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-oxagent-only", 1)
                    .await
                    .unwrap();

            assert_eq!(artifact.status, ArtifactStatus::NoChanges);
            assert!(artifact.commit_sha.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn ref_survives_worktree_dispose() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-survive", None).await.unwrap();
            tokio::fs::write(wt.path.join("feature.txt"), "new\n")
                .await
                .unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-survive", 2)
                    .await
                    .unwrap();
            let ref_name = artifact.ref_name.clone();
            let commit_sha = artifact.commit_sha.clone();

            // Dispose the worktree — the ref must keep the commit reachable.
            wt.dispose().await.unwrap();

            // The ref resolves from the source repo even after the worktree is gone.
            let resolved = run_git(repo, &["rev-parse", &ref_name]).await.unwrap();
            assert_eq!(resolved.trim(), commit_sha);
        })
        .await;
    }

    #[tokio::test]
    async fn delete_ref_removes_it() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-delete-ref", None)
                .await
                .unwrap();
            tokio::fs::write(wt.path.join("gone.txt"), "x\n")
                .await
                .unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-delete", 3)
                    .await
                    .unwrap();
            wt.dispose().await.unwrap();

            // Ref exists.
            run_git(repo, &["rev-parse", &artifact.ref_name])
                .await
                .unwrap();

            // Delete it.
            delete_ref(repo, &artifact.ref_name).await.unwrap();

            // Now it's gone — rev-parse fails.
            let result = run_git_raw(repo, &["rev-parse", &artifact.ref_name]).await;
            if let Ok(out) = result {
                assert!(!out.status.success(), "ref should be gone after delete");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn captured_commit_cherry_picks_cleanly() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            let wt = Worktree::create(repo, "test-cherry", None).await.unwrap();
            tokio::fs::write(wt.path.join("cherry.txt"), "picked\n")
                .await
                .unwrap();

            let artifact =
                capture_worktree_artifact(repo, &wt.path, &wt.base_revision, "run-cherry", 1)
                    .await
                    .unwrap();
            let commit = artifact.commit_sha.clone();
            wt.dispose().await.unwrap();

            // Cherry-pick the captured commit back onto the source repo.
            let result = crate::cherry_pick(repo, &commit).await.unwrap();
            match result {
                crate::CherryPickResult::Applied { new_head } => {
                    assert_ne!(new_head, artifact.base_revision);
                    assert!(repo.join("cherry.txt").exists());
                }
                other => panic!("expected Applied, got {other:?}"),
            }
        })
        .await;
    }

    /// Reproduces the swarm-apply artifact-collision bug: two children each
    /// produce the SAME generated path (e.g. `pkg/__pycache__/__init__.cpython-
    /// 314.pyc` from running `python3 -m unittest`) plus their own disjoint
    /// source. Without artifact filtering, both commits touch the shared `.pyc`
    /// path and the second cherry-pick conflicts. With filtering, the `.pyc` is
    /// excluded from both commits and they apply cleanly in sequence.
    #[tokio::test]
    async fn captured_commits_with_shared_artifacts_apply_without_conflict() {
        with_temp_data_dir(|| async move {
            let dir = init_repo();
            let repo = dir.path();

            // Child 1: unique source + a shared __pycache__ artifact.
            let wt1 = Worktree::create(repo, "child-1", None).await.unwrap();
            tokio::fs::create_dir_all(wt1.path.join("pkg/__pycache__"))
                .await
                .unwrap();
            tokio::fs::write(wt1.path.join("pkg/case.py"), "def snake():\n    pass\n")
                .await
                .unwrap();
            tokio::fs::write(
                wt1.path.join("pkg/__pycache__/__init__.cpython-314.pyc"),
                b"\x00\x00binary",
            )
            .await
            .unwrap();
            let art1 = capture_worktree_artifact(repo, &wt1.path, &wt1.base_revision, "run-art", 1)
                .await
                .unwrap();
            let commit1 = art1.commit_sha.clone();
            wt1.dispose().await.unwrap();

            // Child 2: different source + the SAME shared __pycache__ artifact.
            let wt2 = Worktree::create(repo, "child-2", None).await.unwrap();
            tokio::fs::create_dir_all(wt2.path.join("pkg/__pycache__"))
                .await
                .unwrap();
            tokio::fs::write(wt2.path.join("pkg/stats.py"), "def mean():\n    pass\n")
                .await
                .unwrap();
            tokio::fs::write(
                wt2.path.join("pkg/__pycache__/__init__.cpython-314.pyc"),
                b"\x00\x00binary",
            )
            .await
            .unwrap();
            let art2 = capture_worktree_artifact(repo, &wt2.path, &wt2.base_revision, "run-art", 2)
                .await
                .unwrap();
            let commit2 = art2.commit_sha.clone();
            wt2.dispose().await.unwrap();

            // Neither captured commit carries the .pyc artifact.
            let show1 = run_git(repo, &["show", "--stat", "--name-only", &commit1])
                .await
                .unwrap();
            let show2 = run_git(repo, &["show", "--stat", "--name-only", &commit2])
                .await
                .unwrap();
            assert!(!show1.contains(".pyc"), "child 1 commit must exclude .pyc");
            assert!(!show2.contains(".pyc"), "child 2 commit must exclude .pyc");
            assert!(show1.contains("case.py"));
            assert!(show2.contains("stats.py"));

            // Both cherry-pick onto the parent in sequence — no conflict.
            let r1 = crate::cherry_pick(repo, &commit1).await.unwrap();
            assert!(matches!(r1, crate::CherryPickResult::Applied { .. }));
            let r2 = crate::cherry_pick(repo, &commit2).await.unwrap();
            match r2 {
                crate::CherryPickResult::Applied { .. } => {}
                crate::CherryPickResult::Conflict { message } => {
                    panic!(
                        "second apply should not conflict once artifacts are filtered: {message}"
                    )
                }
            }
            // Both source files landed; the .pyc never did.
            assert!(repo.join("pkg/case.py").exists());
            assert!(repo.join("pkg/stats.py").exists());
            assert!(!repo
                .join("pkg/__pycache__/__init__.cpython-314.pyc")
                .exists());
        })
        .await;
    }

    /// `commit_at_ref` resolves the commit a durable swarm ref points at, and
    /// errors clearly when the ref is missing. This is the resolution the swarm
    /// apply path uses to avoid trusting a client-supplied SHA — the
    /// orchestrator builds the ref name from the run id + child index, so the
    /// resolved commit is provably the run's own capture.
    #[tokio::test]
    async fn commit_at_ref_resolves_and_rejects_missing() {
        let dir = init_repo();
        let repo = dir.path();
        let head = current_head(repo).await.unwrap();

        // Create a ref pointing at HEAD.
        let r = ref_name("run-abc", 1);
        assert!(r.starts_with("refs/oxagent/swarm/run-abc/1"));
        create_ref(repo, &r, &head).await.unwrap();

        // Resolves back to the same SHA.
        let resolved = commit_at_ref(repo, &r).await.unwrap();
        assert_eq!(resolved, head);

        // A missing ref errors (does not panic, does not return garbage).
        let missing = commit_at_ref(repo, "refs/oxagent/swarm/run-abc/999").await;
        assert!(missing.is_err());
    }
}
