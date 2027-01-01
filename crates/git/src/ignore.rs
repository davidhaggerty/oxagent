//! Reviewability probes for instruction files.
//!
//! Two questions decide whether a file may speak as operator instruction
//! (`docs/runtime-contracts.md` § Instruction authority): does the operator's
//! git ignore it, and does git track it? An ignored path is excluded from
//! review by construction — no diff, no pull request — while a tracked path is
//! reviewed material.
//!
//! Both probes fail open: a missing git binary, or a workspace outside any
//! repository, reports "no ignore rules, nothing tracked", which is exactly how
//! a repository-less workspace behaves.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::run_git_raw;

/// Which of `paths` the repository containing `dir` ignores.
///
/// `git check-ignore` reports tracked paths as never ignored (it consults the
/// index), so a committed instruction file always keeps its authority even when
/// an ignore pattern would match its name.
pub async fn ignored_paths(dir: &Path, paths: &[PathBuf]) -> HashSet<PathBuf> {
    let wanted: Vec<(PathBuf, String)> = paths
        .iter()
        .filter_map(|path| repo_relative(dir, path).map(|rel| (path.clone(), rel)))
        .collect();
    if wanted.is_empty() {
        return HashSet::new();
    }
    // NUL framing keeps Git from quoting Unicode or special characters and
    // avoids the Windows command-line limit for a large instruction tree.
    let mut input = Vec::new();
    for (_, rel) in &wanted {
        input.extend_from_slice(rel.as_bytes());
        input.push(0);
    }
    let Ok(output) = crate::tokio_git_with_timeout(
        dir,
        &["check-ignore", "--stdin", "-z"],
        crate::GIT_COMMAND_TIMEOUT,
        &[],
        Some(&input),
    )
    .await
    else {
        return HashSet::new();
    };
    // Exit 1 is "none of these are ignored"; 128 is "not a repository". Both
    // mean no ignore verdict, and both are ordinary answers rather than errors.
    if !output.status.success() {
        return HashSet::new();
    }
    let reported: HashSet<_> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|line| !line.is_empty())
        .collect();
    wanted
        .into_iter()
        .filter(|(_, rel)| reported.contains(rel.as_bytes()))
        .map(|(path, _)| path)
        .collect()
}

/// `true` iff `dir`'s repository ignores `path`.
pub async fn is_ignored(dir: &Path, path: &Path) -> bool {
    !ignored_paths(dir, std::slice::from_ref(&path.to_path_buf()))
        .await
        .is_empty()
}

/// `true` iff `dir`'s repository tracks `path` in the index or at HEAD.
pub async fn is_tracked(dir: &Path, path: &Path) -> bool {
    let Some(rel) = repo_relative(dir, path) else {
        return false;
    };
    run_git_raw(dir, &["ls-files", "--error-unmatch", "--", &rel])
        .await
        .is_ok_and(|output| output.status.success())
}

/// The repository `dir` belongs to, spelled as its **common git directory** —
/// the one path every worktree of that repository shares (`git rev-parse
/// --git-common-dir`). Two trees compare equal here when they are the same
/// repository even though their working directories differ, which is what keeps
/// a session's own linked worktrees inside its instruction scope.
///
/// `None` when `dir` is not in a repository (or git is unavailable), so callers
/// keep their no-repository behavior.
pub async fn repo_identity(dir: &Path) -> Option<PathBuf> {
    let output = run_git_raw(dir, &["rev-parse", "--git-common-dir"])
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let reported = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if reported.is_empty() {
        return None;
    }
    // Inside a work tree git answers with a path relative to `dir` (`.git`, or
    // the worktree's admin dir); resolve it and canonicalize so two spellings
    // of one repository never compare unequal.
    let absolute = if Path::new(&reported).is_absolute() {
        PathBuf::from(&reported)
    } else {
        dir.join(&reported)
    };
    Some(std::fs::canonicalize(&absolute).unwrap_or(absolute))
}

/// `path` spelled relative to `dir`, which is the form git's pathspecs take.
/// `None` when the path sits outside the probed directory.
fn repo_relative(dir: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(dir).ok()?;
    Some(
        rel.to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A repository whose `.gitignore` excludes `scratch/`, holding one
    /// committed file, one ignored file, and one untracked plain file.
    fn fixture(with_commit: bool) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&root)
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {:?}: {:?}", args, out);
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.join(".gitignore"), "scratch/\n").unwrap();
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        let tracked = root.join("AGENTS.md");
        let ignored = root.join("scratch/AGENTS.md");
        let untracked = root.join("notes.txt");
        std::fs::write(&tracked, "root rules\n").unwrap();
        std::fs::write(&ignored, "local rules\n").unwrap();
        std::fs::write(&untracked, "notes\n").unwrap();
        if with_commit {
            git(&["add", "AGENTS.md", ".gitignore"]);
            git(&["commit", "--quiet", "-m", "seed"]);
        }
        (dir, tracked, ignored, untracked)
    }

    #[tokio::test]
    async fn ignored_paths_preserve_nested_native_components_and_unicode() {
        let (dir, _, _, _) = fixture(false);
        let nested = dir.path().join("scratch").join("café").join("AGENTS.md");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "local rules").unwrap();
        assert_eq!(
            repo_relative(dir.path(), &nested).unwrap(),
            "scratch/café/AGENTS.md"
        );
        assert!(is_ignored(dir.path(), &nested).await);
    }

    #[tokio::test]
    async fn ignored_paths_names_only_the_ignored_candidates() {
        let (_dir, tracked, ignored, untracked) = fixture(true);
        let root = tracked.parent().unwrap();
        let found =
            ignored_paths(root, &[tracked.clone(), ignored.clone(), untracked.clone()]).await;
        assert_eq!(found, HashSet::from([ignored.clone()]));
        // And the same probe answers for one path, which is the injector's call.
        assert_eq!(ignored_paths(root, &[ignored]).await.len(), 1);
    }

    #[tokio::test]
    async fn a_committed_file_is_never_reported_ignored() {
        // The index outranks the pattern: a force-added file under an ignored
        // directory is reviewed material, so it keeps its instruction authority.
        let (_dir, tracked, _ignored, _untracked) = fixture(true);
        let root = tracked.parent().unwrap();
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        std::fs::write(root.join("scratch/AGENTS.md"), "x\n").unwrap();
        let out = Command::new("git")
            .args(["add", "--force", "scratch/AGENTS.md"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success());
        let force_added = root.join("scratch/AGENTS.md");
        assert!(ignored_paths(root, &[force_added]).await.is_empty());
    }

    #[tokio::test]
    async fn tracked_reports_the_index_not_the_working_tree() {
        let (_dir, tracked, ignored, untracked) = fixture(true);
        let root = tracked.parent().unwrap();
        assert!(is_tracked(root, &tracked).await);
        assert!(!is_tracked(root, &ignored).await);
        assert!(!is_tracked(root, &untracked).await);
    }

    #[tokio::test]
    async fn a_repository_less_workspace_answers_no_to_both() {
        // Fail open: no repository means no ignore rules and nothing tracked,
        // which is how a plain folder workspace behaves.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("AGENTS.md");
        std::fs::write(&file, "rules\n").unwrap();
        assert!(ignored_paths(dir.path(), std::slice::from_ref(&file))
            .await
            .is_empty());
        assert!(!is_tracked(dir.path(), &file).await);
    }

    #[tokio::test]
    async fn worktrees_share_one_identity_and_nested_repositories_do_not() {
        // The identity is the common git directory: a linked worktree of the
        // same repository compares equal (so its instructions stay in scope),
        // while a nested checkout of another project does not.
        let (_dir, tracked, _ignored, _untracked) = fixture(true);
        let root = tracked.parent().unwrap();
        let linked = root.join("wt");
        let out = Command::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "worktree",
                "add",
                linked.to_str().unwrap(),
            ])
            .current_dir(root)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "{out:?}");

        let nested = root.join("vendor/other");
        std::fs::create_dir_all(&nested).unwrap();
        let init = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&nested)
            .output()
            .expect("git runs");
        assert!(init.status.success());

        let owned = repo_identity(root).await.expect("the fixture is a repo");
        assert_eq!(repo_identity(&linked).await, Some(owned.clone()));
        assert_ne!(repo_identity(&nested).await, Some(owned));
        assert_eq!(repo_identity(&root.join("not-a-repo-missing")).await, None);
    }
}
