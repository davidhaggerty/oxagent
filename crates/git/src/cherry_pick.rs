//! Cherry-pick application onto a repo.

use std::path::Path;

use shared::error::{Error, Result};

use crate::run_git_raw;

/// Outcome of applying a commit via [`cherry_pick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CherryPickResult {
    /// The commit was applied cleanly. `new_head` is the resulting HEAD sha.
    Applied { new_head: String },
    /// The commit could not be applied due to a merge conflict. The target
    /// repo is left clean (the cherry-pick was aborted) — no partial merge
    /// state. `message` carries git's diagnostic.
    Conflict { message: String },
}

/// Cherry-pick `commit` onto the current branch of `repo`.
///
/// On success, returns [`CherryPickResult::Applied`] with the new HEAD. On a
/// merge conflict, runs `git cherry-pick --abort` so `repo` is never left
/// mid-merge — this is a deliberate divergence from the prototype (which left
/// the worktree resolvable), chosen because OxAgent applies onto the user's
/// actual repo, where partial-merge state is dangerous.
///
/// No caller in Steps 1–3; included per `docs/grug-swarm.md` §1.1 so the
/// crate's worktree lifecycle API is complete for Part 2's integration flow.
pub async fn cherry_pick(repo: &Path, commit: &str) -> Result<CherryPickResult> {
    let commit = commit.trim();
    if commit.is_empty() {
        return Err(Error::Tool(
            "cherry_pick: commit argument is empty".to_string(),
        ));
    }

    let out = run_git_raw(repo, &["cherry-pick", commit]).await?;
    if out.status.success() {
        let head = crate::run_git(repo, &["rev-parse", "HEAD"]).await?;
        return Ok(CherryPickResult::Applied {
            new_head: head.trim().to_string(),
        });
    }

    // Conflict (or other failure). Abort so the repo is clean.
    let _ = run_git_raw(repo, &["cherry-pick", "--abort"]).await;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let message = if stderr.is_empty() { stdout } else { stderr };
    Ok(CherryPickResult::Conflict { message })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::current_head;
    use crate::test_support::init_repo;

    #[tokio::test]
    async fn clean_cherry_pick_applies() {
        let dir = init_repo();
        let repo = dir.path();
        let base = current_head(repo).await.unwrap();

        // Create a new commit on the main branch.
        std::fs::write(repo.join("feature.txt"), "new\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(repo)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "feature"])
            .current_dir(repo)
            .output()
            .unwrap();
        let feature_commit = current_head(repo).await.unwrap();

        // Reset back to base so we can cherry-pick the feature commit.
        crate::run_git_raw(repo, &["reset", "--hard", &base])
            .await
            .unwrap();
        assert!(!repo.join("feature.txt").exists());

        let result = cherry_pick(repo, &feature_commit).await.unwrap();
        match result {
            CherryPickResult::Applied { new_head } => {
                assert_ne!(new_head, base);
                assert!(repo.join("feature.txt").exists());
            }
            other => panic!("expected Applied, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn conflicting_cherry_pick_aborts_and_leaves_repo_clean() {
        let dir = init_repo();
        let repo = dir.path();
        let base = current_head(repo).await.unwrap();

        // Commit A: change README to "from-a".
        std::fs::write(repo.join("README.md"), "from-a\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(repo)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "a"])
            .current_dir(repo)
            .output()
            .unwrap();
        let commit_a = current_head(repo).await.unwrap();

        // Reset to base, then commit B: change the same line to "from-b".
        crate::run_git_raw(repo, &["reset", "--hard", &base])
            .await
            .unwrap();
        std::fs::write(repo.join("README.md"), "from-b\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(repo)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "b"])
            .current_dir(repo)
            .output()
            .unwrap();

        // Cherry-picking A onto B conflicts.
        let result = cherry_pick(repo, &commit_a).await.unwrap();
        match result {
            CherryPickResult::Conflict { .. } => {}
            other => panic!("expected Conflict, got {other:?}"),
        }

        // Repo must be clean (no mid-merge state).
        let is_clean = crate::repo_is_clean(repo).await.unwrap();
        assert!(is_clean, "repo should be clean after conflict abort");

        // And README should still contain from-b (the abort reverted the pick).
        let readme = std::fs::read_to_string(repo.join("README.md")).unwrap();
        assert_eq!(readme, "from-b\n");
    }

    #[tokio::test]
    async fn empty_commit_argument_errors() {
        let dir = init_repo();
        let result = cherry_pick(dir.path(), "   ").await;
        assert!(result.is_err());
    }
}
