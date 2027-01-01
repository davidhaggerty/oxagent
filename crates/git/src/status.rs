//! Read-only git repo status queries.

use std::path::Path;

use shared::error::{Error, Result};

use crate::{run_git, run_git_raw};

/// A snapshot of a git repo's state at a point in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoStatus {
    /// The full HEAD revision sha (40 hex chars), or empty if git returned
    /// nothing (e.g. an unborn branch with no commits).
    pub head: String,
    /// The current branch name, or `None` if HEAD is detached.
    pub branch: Option<String>,
    /// `true` iff the working tree has no staged, unstaged, or untracked
    /// changes. Mirrors the prototype's "clean including untracked" rule
    /// (`require_clean_repo_async` in `labubu_agi/src/workspace.rs:39`).
    pub is_clean: bool,
    /// Workspace-relative paths of files that are staged, modified, or
    /// untracked, de-duplicated and sorted. Empty iff `is_clean`.
    pub dirty_files: Vec<String>,
}

/// Get the full status of `repo` in a single `git status` call.
///
/// Uses `--porcelain=v1 --branch` so the branch header and changed files come
/// from one atomic invocation (rather than the prototype's three separate
/// `status`/`rev-parse` calls). Format (verified against git 2.x):
///
/// ```text
/// ## <branch>            <- branch header, or "## HEAD (no branch)" if detached
///  XY <path>             <- one line per changed file; XY is a two-char status
/// ```
///
/// Untracked files appear as `?? <path>` and are included (so `is_clean`
/// requires a truly clean tree). Renames (`R old -> new`) report both paths.
pub async fn repo_status(repo: &Path) -> Result<RepoStatus> {
    // --porcelain=v1 -z would be NUL-delimited; v1 without -z is newline-
    // delimited, which is easier to parse correctly and handles realistic
    // paths (spaces, not embedded newlines) for the common case.
    let out = run_git_raw(repo, &["status", "--porcelain=v1", "--branch"]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git status failed in {}: {}",
            repo.display(),
            stderr
        )));
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let mut branch: Option<String> = None;
    let mut dirty: Vec<String> = Vec::new();

    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            branch = parse_branch_header(rest);
        } else if line.len() >= 3 {
            // Every changed-file line is "XY <path>" (2 status chars + a space).
            // Renames/copies are "XY old -> new" — take the new path.
            let path_field = &line[3..];
            let path = path_field.rsplit(" -> ").next().unwrap_or(path_field);
            if !path.is_empty() {
                dirty.push(path.to_string());
            }
        }
    }

    // HEAD separately — `--porcelain` doesn't include it. One extra call, but
    // only when the caller actually asked for head via repo_status (the
    // dedicated current_head/dirty_files helpers below avoid it).
    let head = run_git(repo, &["rev-parse", "HEAD"])
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    dirty.sort();
    dirty.dedup();
    let is_clean = dirty.is_empty();

    Ok(RepoStatus {
        head,
        branch,
        is_clean,
        dirty_files: dirty,
    })
}

/// Drop the Windows verbatim prefix (`\\?\`) that `std::fs::canonicalize`
/// adds, so the path keeps the plain spelling git prints (`C:/...`) and stays
/// usable in messages and comparisons. `\\?\UNC\server\share` folds back to
/// `\\server\share`; a path without the prefix comes back unchanged.
pub fn strip_verbatim_prefix(path: &Path) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    let plain = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        return path.to_path_buf();
    };
    std::path::PathBuf::from(plain)
}

/// Resolve the toplevel directory of the repository containing `dir`
/// (`git rev-parse --show-toplevel`). `None` on any failure — no repo, git
/// missing, an unreadable worktree — so callers can treat a missing toplevel
/// as "this directory is the root" (the agents.md instruction-file walk-up
/// anchors on it).
///
/// The result is the real path (symlinks resolved, matching what callers get
/// from `std::fs::canonicalize` on a workspace behind a symlinked checkout)
/// with the Windows verbatim prefix stripped, so it agrees with both the
/// canonical form and git's own `C:/...` spelling.
pub async fn repo_toplevel(dir: &Path) -> Option<std::path::PathBuf> {
    let out = run_git_raw(dir, &["rev-parse", "--show-toplevel"])
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let toplevel = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if toplevel.is_empty() {
        return None;
    }
    let raw = std::path::PathBuf::from(toplevel);
    let resolved = raw.canonicalize().unwrap_or(raw);
    Some(strip_verbatim_prefix(&resolved))
}

/// `true` iff `repo` has a clean working tree (no staged/unstaged/untracked
/// changes). Cheaper than [`repo_status`] — one `git status --porcelain` call,
/// no `rev-parse` for HEAD.
pub async fn repo_is_clean(repo: &Path) -> Result<bool> {
    let out = run_git_raw(repo, &["status", "--porcelain=v1"]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git status failed in {}: {}",
            repo.display(),
            stderr
        )));
    }
    Ok(out.stdout.is_empty())
}

/// The current HEAD revision sha of `repo`. Errors if the repo has no commits
/// (unborn HEAD) or git isn't available.
pub async fn current_head(repo: &Path) -> Result<String> {
    let head = run_git(repo, &["rev-parse", "HEAD"]).await?;
    let trimmed = head.trim().to_string();
    if trimmed.is_empty() {
        return Err(Error::Tool(format!(
            "git rev-parse HEAD returned empty in {}",
            repo.display()
        )));
    }
    Ok(trimmed)
}

/// Workspace-relative paths of files that are staged, modified, or untracked
/// in `repo`. Sorted and de-duplicated. Empty iff the tree is clean.
///
/// This is what the gateway's dirty-tree 409 response returns to the client.
pub async fn dirty_files(repo: &Path) -> Result<Vec<String>> {
    let out = run_git_raw(repo, &["status", "--porcelain=v1"]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git status failed in {}: {}",
            repo.display(),
            stderr
        )));
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let mut files: Vec<String> = body
        .lines()
        .filter(|line| line.len() >= 3)
        .map(|line| {
            let path_field = &line[3..];
            path_field
                .rsplit(" -> ")
                .next()
                .unwrap_or(path_field)
                .to_string()
        })
        .filter(|p| !p.is_empty())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Workspace-relative paths of the untracked (`??`) entries in `repo`,
/// sorted and de-duplicated. Rename pairs never appear here (they are
/// tracked-side), so no `old -> new` splitting is needed.
async fn untracked_files(repo: &Path) -> Result<Vec<String>> {
    let out = run_git_raw(repo, &["status", "--porcelain=v1"]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git status failed in {}: {}",
            repo.display(),
            stderr
        )));
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let mut files: Vec<String> = body
        .lines()
        .filter(|line| line.len() >= 4 && line.starts_with("?? "))
        .map(|line| line[3..].to_string())
        .filter(|p| !p.is_empty())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Upper bound on the material [`diff_head_material`] returns, so a huge
/// working-tree change cannot blow the caller's prompt budget.
pub const DIFF_MATERIAL_CAP_CHARS: usize = 16_000;

/// The material a commit message describes: the working-tree diff against
/// HEAD (staged + unstaged) plus the untracked file paths. Untracked content
/// is not in `git diff HEAD`, so those files contribute their names only —
/// enough for the message to mention them, not enough to leak their bodies
/// into a prompt. Capped at [`DIFF_MATERIAL_CAP_CHARS`] on a char boundary.
/// Empty when the tree is clean.
pub async fn diff_head_material(repo: &Path) -> Result<String> {
    let diff = run_git_raw(repo, &["diff", "HEAD"]).await?;
    if !diff.status.success() {
        let stderr = String::from_utf8_lossy(&diff.stderr).trim().to_string();
        return Err(Error::Tool(format!(
            "git diff HEAD failed in {}: {}",
            repo.display(),
            stderr
        )));
    }
    let tracked = String::from_utf8_lossy(&diff.stdout).to_string();
    // Untracked entries are exactly the `?? <path>` porcelain lines; they
    // never appear in `git diff HEAD` itself.
    let untracked = untracked_files(repo).await?;

    let mut material = String::new();
    if !tracked.trim().is_empty() {
        material.push_str(&tracked);
    }
    if !untracked.is_empty() {
        if !material.is_empty() {
            material.push('\n');
        }
        material.push_str("Untracked files (new, content not shown):\n");
        for path in &untracked {
            material.push_str("- ");
            material.push_str(path);
            material.push('\n');
        }
    }
    if material.len() > DIFF_MATERIAL_CAP_CHARS {
        let mut end = DIFF_MATERIAL_CAP_CHARS;
        while !material.is_char_boundary(end) {
            end -= 1;
        }
        material.truncate(end);
        material.push_str("\n… (diff truncated)");
    }
    Ok(material)
}

/// Parse the branch name out of a `## <rest>` porcelain v1 header. Returns
/// `None` for detached HEAD. Handles the common `## main` / `## feature/x`
/// forms and the `## main...upstream/main [ahead 2]` tracking form; the
/// `[ahead N]` / `[gone]` trailer is stripped.
fn parse_branch_header(rest: &str) -> Option<String> {
    if rest.starts_with("HEAD (no branch)") || rest.starts_with("No commits yet") {
        return None;
    }
    // Strip any upstream-tracking and ahead/behind trailer.
    let head_token = rest.split(['.', '[', ' ']).next()?;
    let trimmed = head_token.trim();
    if trimmed.is_empty() || trimmed == "HEAD" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;

    #[test]
    fn parse_branch_header_plain() {
        assert_eq!(parse_branch_header("main"), Some("main".to_string()));
    }

    #[test]
    fn parse_branch_header_with_upstream() {
        assert_eq!(
            parse_branch_header("main...origin/main"),
            Some("main".to_string())
        );
        assert_eq!(
            parse_branch_header("feature/x...origin/feature/x [ahead 2]"),
            Some("feature/x".to_string())
        );
    }

    #[test]
    fn parse_branch_header_detached() {
        assert_eq!(parse_branch_header("HEAD (no branch)"), None);
    }

    #[test]
    fn parse_branch_header_unborn() {
        assert_eq!(parse_branch_header("No commits yet on main"), None);
    }

    #[test]
    fn strip_verbatim_prefix_drops_the_windows_device_prefix() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\runner\repo")),
            std::path::PathBuf::from(r"C:\Users\runner\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\repo")),
            std::path::PathBuf::from(r"\\server\share\repo")
        );
    }

    #[test]
    fn strip_verbatim_prefix_leaves_plain_paths_alone() {
        assert_eq!(
            strip_verbatim_prefix(Path::new("/home/runner/repo")),
            std::path::PathBuf::from("/home/runner/repo")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\runner\repo")),
            std::path::PathBuf::from(r"C:\Users\runner\repo")
        );
    }

    #[tokio::test]
    async fn diff_head_material_is_empty_on_a_clean_tree() {
        let repo = init_repo();
        let material = diff_head_material(repo.path()).await.unwrap();
        assert!(material.trim().is_empty());
    }

    #[tokio::test]
    async fn diff_head_material_covers_tracked_and_untracked() {
        let repo = init_repo();
        let p = repo.path();
        std::fs::write(p.join("README.md"), "hello again\n").unwrap();
        std::fs::write(p.join("brand-new.txt"), "secret body\n").unwrap();
        let material = diff_head_material(p).await.unwrap();
        // The tracked edit appears as a real diff.
        assert!(material.contains("diff --git"), "material: {material}");
        assert!(material.contains("hello again"), "material: {material}");
        // The untracked file contributes its name, never its body.
        assert!(material.contains("brand-new.txt"), "material: {material}");
        assert!(!material.contains("secret body"), "material: {material}");
    }
}
