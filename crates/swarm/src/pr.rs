//! PR fan-out publication (F-SWARM-12) — the `apply_policy = "pr"` landing
//! path: each captured child's work becomes its own
//! branch in the parent repo, is pushed to `origin`, and opens one `gh` pull
//! request. The operator reviews and merges at the PR; the planner never
//! cherry-picks (the `swarm_apply` tool refuses under this policy).
//!
//! Everything here runs host-side in the orchestrator — the same trust level
//! as the artifact capture itself, and an explicit operator choice (the
//! launch pinned the policy) — never as a sandboxed child command. Best-
//! effort by contract: a publication failure is annotated on the child's
//! report and the artifact ref still holds the work, so the operator can
//! apply it by hand or a later launch can retry; it never fails the child.

use std::path::Path;

use shared::error::{Error, Result};

/// Upper bound on one `gh pr create` call (network + GitHub API). Generous
/// for repo resolution plus form creation; the child is killed on expiry.
const GH_PR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The task-text echo cap in the PR body — the PR is the review surface, so
/// it carries the contract verbatim, but a pathological task body must not
/// become a pathological PR description.
const PR_BODY_TASK_CAP: usize = 4000;

/// The PR branch for one child: `oxagent-swarm/<safe run id>-w<wave>c<child>`.
/// Namespaced away from the worktree branches (`swarm-<uuid>`) and the
/// operator's own branches; deterministic, so a re-publish force-moves the
/// same branch instead of stacking `…-v2` names.
pub fn pr_branch_name(swarm_run_id: &str, wave_index: i64, child_index: usize) -> String {
    format!(
        "oxagent-swarm/{}-w{wave_index}c{child_index}",
        git::safe_component(swarm_run_id)
    )
}

/// The PR title: the task's first line, whitespace-collapsed, capped at 72
/// chars (git's soft subject limit). Falls back to a stable name for a blank
/// or whitespace task.
pub fn pr_title(task: &str) -> String {
    let first_line = task
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("swarm child changes");
    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= 72 {
        collapsed
    } else {
        format!("{}…", collapsed.chars().take(71).collect::<String>())
    }
}

/// What [`publish_child_pr`] did for one child. `pr_url` is `None` when the
/// repo had no `origin` to push to (branch-only landing; the annotation
/// tells the operator where the work sits).
#[derive(Debug, Clone, PartialEq)]
pub struct PrPublication {
    pub branch: String,
    /// The branch the PR targets — the parent workspace's checked-out branch
    /// (review against what the operator is on), falling back to `main` on a
    /// detached HEAD.
    pub base: String,
    pub pr_url: Option<String>,
}

/// The one child's publish context — everything [`publish_child_pr`] needs,
/// bundled (the orchestrator call site stays readable and clippy stays quiet).
pub(crate) struct PrChildContext<'a> {
    pub repo: &'a Path,
    pub swarm_run_id: &'a str,
    pub wave_index: i64,
    pub child_index: usize,
    /// The capture commit the branch points at.
    pub commit_sha: &'a str,
    pub task: &'a str,
    pub specialist: &'a str,
    /// The child's terminal status string, rendered into the PR body.
    pub status_word: &'a str,
    pub changed_files: &'a [String],
}

/// Publish one captured child's work: branch at the capture commit in the
/// parent repo (the capture commit is already in its object database), push
/// to `origin`, open the PR. Errors name the step that failed.
pub(crate) async fn publish_child_pr(child: &PrChildContext<'_>) -> Result<PrPublication> {
    let repo = child.repo;
    let branch = pr_branch_name(child.swarm_run_id, child.wave_index, child.child_index);
    let base = git::current_branch(repo)
        .await?
        .unwrap_or_else(|| "main".to_string());
    // The branch is the landing even when nothing can be pushed: the capture
    // commit lives in the shared object database, the branch makes it a
    // first-class ref the operator can see, push, or cherry-pick later.
    git::create_branch_at(repo, &branch, child.commit_sha).await?;

    if !git::has_remote(repo, "origin").await? {
        // Local-only repo: the branch is the landing. A clear, non-error
        // outcome — the operator asked for PR flow but has nowhere to open
        // one; the work is still reachable under a first-class branch.
        return Ok(PrPublication {
            branch,
            base,
            pr_url: None,
        });
    }
    git::push_branch(repo, "origin", &branch).await?;

    let title = pr_title(child.task);
    let body = pr_body(
        child.task,
        child.specialist,
        child.status_word,
        child.changed_files,
        child.swarm_run_id,
        child.wave_index,
        child.child_index,
    );
    let url = create_gh_pr(repo, &branch, &base, &title, &body).await?;
    Ok(PrPublication {
        branch,
        base,
        pr_url: Some(url),
    })
}

/// Run `gh pr create` and extract the PR URL from its output. `gh` prints
/// the URL (stdout, sometimes with noise on stderr) on success.
async fn create_gh_pr(
    repo: &Path,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<String> {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args([
        "pr", "create", "--head", branch, "--base", base, "--title", title, "--body", body,
    ]);
    cmd.current_dir(repo);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    let output = tokio::time::timeout(GH_PR_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            Error::Tool(format!(
                "gh pr create timed out after {GH_PR_TIMEOUT:?} (child killed)"
            ))
        })?
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::Tool(
                    "gh CLI not found on PATH — install the GitHub CLI (or launch with \
                     apply_policy \"agent\"/\"manual\")"
                        .to_string(),
                )
            } else {
                Error::Tool(format!("gh pr create failed to spawn: {error}"))
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Error::Tool(format!("gh pr create failed: {stderr}")));
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    combined
        .split_whitespace()
        .find(|token| token.starts_with("https://") && token.contains("/pull/"))
        .map(|url| url.trim_end_matches('.').to_string())
        .ok_or_else(|| {
            Error::Tool(
                "gh pr create succeeded but its output carried no pull-request URL".to_string(),
            )
        })
}

/// The PR body: the task contract verbatim (capped), the child's outcome
/// stats, and the provenance footer that ties the PR back to the run.
pub fn pr_body(
    task: &str,
    specialist: &str,
    status_word: &str,
    changed_files: &[String],
    swarm_run_id: &str,
    wave_index: i64,
    child_index: usize,
) -> String {
    let mut body = String::from("## Task\n\n");
    let task = task.trim();
    if task.chars().count() > PR_BODY_TASK_CAP {
        let head: String = task.chars().take(PR_BODY_TASK_CAP).collect();
        body.push_str(&head);
        body.push_str("\n\n…[truncated — the full contract lives in the planner transcript]");
    } else {
        body.push_str(task);
    }
    body.push_str("\n\n## Outcome\n\n");
    body.push_str(&format!("- Specialist: `{specialist}`\n"));
    body.push_str(&format!("- Status: {status_word}\n"));
    body.push_str(&format!("- Changed files ({}):", changed_files.len()));
    if changed_files.is_empty() {
        body.push_str(" none\n");
    } else {
        for path in changed_files.iter().take(20) {
            body.push_str(&format!("\n  - `{path}`"));
        }
        if changed_files.len() > 20 {
            body.push_str(&format!("\n  - … and {} more", changed_files.len() - 20));
        }
        body.push('\n');
    }
    body.push_str(&format!(
        "\n---\n\nGenerated by OxAgent Grug Swarm — run `{swarm_run_id}`, wave \
         {wave_index}, child {child_index} (`apply_policy = \"pr\"`). Review and \
         merge, or close this PR to discard the child's work.\n"
    ));
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_are_namespaced_and_deterministic() {
        let name = pr_branch_name("6f1e0f2a-1111-2222-3333-444455556666", 2, 3);
        assert!(name.starts_with("oxagent-swarm/"), "{name}");
        assert!(name.ends_with("-w2c3"), "{name}");
        assert_eq!(
            name,
            pr_branch_name("6f1e0f2a-1111-2222-3333-444455556666", 2, 3),
            "a re-publish reuses the same branch"
        );
        // A run id with path-hostile characters is sanitized into the same
        // component space as the worktree root names.
        let hostile = pr_branch_name("../../etc;rm -rf", 1, 1);
        let after_prefix = hostile.strip_prefix("oxagent-swarm/").unwrap();
        assert!(
            !after_prefix.contains('/') && !after_prefix.contains(".."),
            "{hostile}"
        );
    }

    #[test]
    fn titles_collapse_to_the_first_line_capped_at_72() {
        assert_eq!(
            pr_title("Fix the retry loop\n\nwith details"),
            "Fix the retry loop"
        );
        let long = format!("do the thing {}", "x".repeat(200));
        let title = pr_title(&long);
        assert_eq!(title.chars().count(), 72, "{title}");
        assert!(title.ends_with('…'));
        assert_eq!(pr_title("   \n\t "), "swarm child changes");
    }

    #[test]
    fn bodies_carry_contract_outcome_and_provenance() {
        let body = pr_body(
            "Implement the retry helper — done when tests pass.",
            "grug-fast",
            "completed",
            &["src/retry.rs".to_string(), "src/client.rs".to_string()],
            "run-123",
            2,
            1,
        );
        assert!(body.contains("Implement the retry helper"), "{body}");
        assert!(body.contains("`grug-fast`"), "{body}");
        assert!(body.contains("Status: completed"), "{body}");
        assert!(body.contains("`src/retry.rs`"), "{body}");
        assert!(body.contains("wave 2, child 1"), "{body}");
        assert!(body.contains("apply_policy = \"pr\""), "{body}");
        // The file list caps at 20 with an explicit remainder.
        let many: Vec<String> = (0..30).map(|i| format!("src/f{i}.rs")).collect();
        let body = pr_body("t", "s", "completed", &many, "r", 1, 1);
        assert!(body.contains("… and 10 more"), "{body}");
        // A huge task body is truncated with a marker, never dropped silently.
        let epic = format!("contract head {}\n\n{}", "y".repeat(6000), "tail");
        let body = pr_body(&epic, "s", "completed", &[], "r", 1, 1);
        assert!(body.contains("contract head"), "{body}");
        assert!(!body.contains("tail"), "{body}");
        assert!(body.contains("[truncated"), "{body}");
    }
}
