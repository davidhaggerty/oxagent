//! Branch primitives for the swarm PR fan-out apply policy (F-SWARM-12).
//!
//! Under `apply_policy = "pr"` a captured child's work is published instead
//! of cherry-picked: a branch is created at the captured commit in the
//! source repo (worktrees share the object database, so the commit is
//! already there — the branch makes it a first-class ref a remote can take),
//! then pushed and turned into one `gh` pull request per child. These are
//! host-owned git operations — the same trust level as the artifact capture
//! itself — never model-issued commands.

use std::path::Path;

use shared::error::Result;

use crate::run_git;

/// Create `branch` at `commit`, force-moving it if it already exists. A
/// retry (child re-published after a failed push) must land on the fresh
/// capture, never a stale branch.
pub async fn create_branch_at(repo: &Path, branch: &str, commit: &str) -> Result<()> {
    run_git(repo, &["branch", "--force", branch, commit])
        .await
        .map(|_| ())
}

/// The repo's checked-out branch name. `None` on a detached HEAD (or an
/// unborn branch) — callers pick a PR base fallback instead of failing.
pub async fn current_branch(repo: &Path) -> Result<Option<String>> {
    match run_git(repo, &["symbolic-ref", "--short", "HEAD"]).await {
        Ok(out) => {
            let name = out.trim().to_string();
            Ok((!name.is_empty()).then_some(name))
        }
        // `symbolic-ref` exits non-zero exactly when HEAD is detached; a
        // genuinely broken repo surfaces later at the branch/push step.
        Err(_) => Ok(None),
    }
}

/// Whether the repo has a remote named `remote`. A repository without the
/// remote (the common local-only case) skips the push + PR steps with a
/// clear annotation instead of failing every child.
pub async fn has_remote(repo: &Path, remote: &str) -> Result<bool> {
    let out = run_git(repo, &["remote"]).await?;
    Ok(out.lines().any(|line| line.trim() == remote))
}

/// Push `branch` to `remote`. Network-bound; the shared git timeout applies.
pub async fn push_branch(repo: &Path, remote: &str, branch: &str) -> Result<()> {
    run_git(
        repo,
        &[
            "push",
            "--set-upstream",
            remote,
            &format!("{branch}:{branch}"),
        ],
    )
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;

    #[tokio::test]
    async fn branch_created_at_commit_and_current_branch_reads_back() {
        let repo = init_repo();
        let head = crate::current_head(repo.path()).await.unwrap();
        // `git init`'s default branch name varies by git version — read it,
        // don't assume it.
        let on = current_branch(repo.path())
            .await
            .unwrap()
            .expect("on a branch");
        crate::create_branch_at(repo.path(), "oxagent-swarm/run-1-w1c1", &head)
            .await
            .unwrap();
        // The checked-out branch is unchanged by creating another branch...
        assert_eq!(current_branch(repo.path()).await.unwrap(), Some(on));
        // ...and the new branch points exactly at the captured commit.
        let branch_head = run_git(repo.path(), &["rev-parse", "oxagent-swarm/run-1-w1c1"])
            .await
            .unwrap();
        assert_eq!(branch_head.trim(), head);
    }

    #[tokio::test]
    async fn branch_force_moves_on_replay() {
        let repo = init_repo();
        let head = crate::current_head(repo.path()).await.unwrap();
        // A child commit on a temp worktree-free path: just create a second
        // commit via a follow-up ref target (any hash differs from HEAD).
        std::fs::write(repo.path().join("next.txt"), "v2\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "next"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let head2 = crate::current_head(repo.path()).await.unwrap();
        assert_ne!(head, head2);

        crate::create_branch_at(repo.path(), "oxagent-swarm/replayed", &head)
            .await
            .unwrap();
        crate::create_branch_at(repo.path(), "oxagent-swarm/replayed", &head2)
            .await
            .unwrap();
        let at = run_git(repo.path(), &["rev-parse", "oxagent-swarm/replayed"])
            .await
            .unwrap();
        assert_eq!(at.trim(), head2, "a re-publish must move the branch");
    }

    #[tokio::test]
    async fn detached_head_reports_no_current_branch() {
        let repo = init_repo();
        std::process::Command::new("git")
            .args(["checkout", "-q", "--detach", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert_eq!(current_branch(repo.path()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn remote_presence_is_detected() {
        let repo = init_repo();
        assert!(!has_remote(repo.path(), "origin").await.unwrap());
        std::process::Command::new("git")
            .args(["remote", "add", "origin", "https://example.invalid/x.git"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(has_remote(repo.path(), "origin").await.unwrap());
    }
}
