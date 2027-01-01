//! Commit attribution (`[agent.loop] commit_attribution`): a managed
//! `prepare-commit-msg` hook that rewrites commit messages in session
//! workspaces before they land.
//!
//! The trailer a commit carries is whatever the model typed into `git commit`
//! — and model-vendor co-author trailers (`Co-Authored-By: GPT …`) are a
//! training habit of some models, not anything OxAgent writes. Prose
//! conventions lose to recency in a long transcript, so the enforcement lives
//! in git itself: the hook drops model-vendor co-author trailers and, in
//! `oxagent` mode, appends the platform trailer via `git interpret-trailers`.
//!
//! Install discipline:
//! - the hook is written only right before a `git commit` spawns (the same
//!   narrow trigger the land gate uses), so a workspace that never commits is
//!   never touched;
//! - a hook OxAgent did not write (no sentinel) is never clobbered;
//! - `off` removes a managed hook but leaves foreign ones alone;
//! - every failure is a logged no-op — attribution must never break a commit.

use config::CommitAttribution;
use std::path::{Path, PathBuf};

/// Marks a hook as OxAgent-managed; the installer refuses to touch a
/// `prepare-commit-msg` that lacks it.
const HOOK_SENTINEL: &str = "# oxagent-commit-attribution:v1";

/// The trailer appended in `oxagent` mode. The platform identity, not the
/// model's.
const OXAGENT_TRAILER: &str = "Co-Authored-By: OxAgent <noreply@oxagent.dev>";

/// The model-vendor signatures a co-author trailer is stripped for: vendor
/// noreply domains plus the model names some models self-attribute with.
/// Deliberately a denylist, not "strip every co-author trailer" — a human
/// collaborator's trailer must survive.
const VENDOR_SIGNATURES: &[&str] = &[
    "openai.com",
    "google.com",
    "x.ai",
    "mistral.ai",
    "deepseek.com",
    "moonshot.ai",
    "GPT",
    "Gemini",
    "Copilot",
];

/// The `prepare-commit-msg` hook body for `mode`. POSIX sh; exits 0 on every
/// path so a broken environment degrades to an unrewritten message, never a
/// failed commit.
fn hook_script(mode: CommitAttribution) -> String {
    let vendor_pattern = VENDOR_SIGNATURES
        .iter()
        .map(|signature| signature.replace('.', "\\."))
        .collect::<Vec<_>>()
        .join("|");
    // Also catch versioned model signatures from unnamed vendors. Keep
    // ordinary human co-authors, including hosted users' noreply addresses.
    let vendor_pattern = format!("{vendor_pattern}|[[:digit:]]+[.][[:digit:]]+.*<noreply@");
    let append = match mode {
        CommitAttribution::OxAgent => format!(
            "git interpret-trailers --if-exists addIfDifferent --trailer \"{OXAGENT_TRAILER}\" \
             --in-place \"$msg\" >/dev/null 2>&1 \\\n  || printf '\\n{OXAGENT_TRAILER}\\n' >> \"$msg\"\n"
        ),
        CommitAttribution::Strip | CommitAttribution::Off => String::new(),
    };
    format!(
        "#!/bin/sh\n\
         {HOOK_SENTINEL} mode={mode}\n\
         # Rewrites the commit message before it lands: drops model-vendor\n\
         # Co-Authored-By trailers{append_note}. Deleting this file restores\n\
         # stock git behavior; OxAgent reinstalls it per\n\
         # [agent.loop] commit_attribution.\n\
         msg=\"$1\"\n\
         [ -n \"$msg\" ] && [ -f \"$msg\" ] || exit 0\n\
         sed -E '/^[Cc]o-[Aa]uthored-[Bb]y:[[:space:]].*({vendor_pattern})/d' \
         \"$msg\" > \"$msg.oxa\" 2>/dev/null \\\n  \
         && mv \"$msg.oxa\" \"$msg\" || rm -f \"$msg.oxa\"\n\
         {append}\
         exit 0\n",
        mode = mode.as_str(),
        append_note = if append.is_empty() {
            ""
        } else {
            " and appends the OxAgent trailer"
        },
    )
}

/// `<workspace>/.git` resolved for both layouts: a real directory and a
/// gitfile pointer (`gitdir: …`, linked worktrees). `None` when the workspace
/// is not a git repository.
fn resolve_git_dir(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace.join(".git");
    if std::fs::metadata(&dot_git)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Some(dot_git);
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let target = content.strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(target);
    Some(if path.is_absolute() {
        path
    } else {
        workspace.join(path)
    })
}

/// Ensure the workspace's `prepare-commit-msg` hook matches `mode`. Sync and
/// best-effort: called on the exec path right before a `git commit` spawns,
/// so it must be cheap (one stat when already current) and must never fail
/// the tool call.
pub(crate) fn ensure_commit_attribution_hook(workspace: &Path, mode: CommitAttribution) {
    let outcome = (|| -> std::io::Result<()> {
        let Some(git_dir) = resolve_git_dir(workspace) else {
            return Ok(()); // not a repository — nothing to attribute
        };
        let hooks = git_dir.join("hooks");
        let path = hooks.join("prepare-commit-msg");
        if mode == CommitAttribution::Off {
            if path.is_file()
                && std::fs::read_to_string(&path)
                    .map(|content| content.contains(HOOK_SENTINEL))
                    .unwrap_or(false)
            {
                std::fs::remove_file(&path)?;
            }
            return Ok(());
        }
        let desired = hook_script(mode);
        if let Ok(existing) = std::fs::read_to_string(&path) {
            if existing == desired {
                return Ok(()); // already current — the common case, one stat
            }
            if !existing.contains(HOOK_SENTINEL) {
                tracing::warn!(
                    hook = %path.display(),
                    "a foreign prepare-commit-msg hook exists; commit attribution left unmanaged"
                );
                return Ok(());
            }
        }
        std::fs::create_dir_all(&hooks)?;
        std::fs::write(&path, desired)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        tracing::warn!(
            ?error,
            workspace = %workspace.display(),
            "commit-attribution hook install failed; the commit proceeds unattributed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_hook(mode: CommitAttribution, message: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let msg = dir.path().join("COMMIT_EDITMSG");
        std::fs::write(&msg, message).unwrap();
        let script = dir.path().join("hook");
        std::fs::write(&script, hook_script(mode)).unwrap();
        let status = std::process::Command::new("sh")
            .arg(&script)
            .arg(&msg)
            .status()
            .expect("sh must run");
        assert!(status.success(), "the hook must never fail a commit");
        std::fs::read_to_string(&msg).unwrap()
    }

    const MODEL_TRAILER: &str = "Co-Authored-By: GPT <noreply@openai.com>\n";
    const HUMAN_TRAILER: &str = "Co-Authored-By: Dana Reviewer <dana@example.com>\n";

    #[test]
    fn versioned_model_trailer_is_stripped_in_both_modes_and_humans_survive() {
        let model = "Co-Authored-By: Example Model 4.8 (large) <noreply@example.org>\n";
        let github_human =
            "Co-Authored-By: Dana Reviewer <12345678+dana@users.noreply.github.com>\n";
        let numbered_human = "Co-Authored-By: Dana 2.0 Reviewer <dana@example.com>\n";
        let message = format!("subject\n\n{model}{github_human}{numbered_human}");
        for mode in [CommitAttribution::Strip, CommitAttribution::OxAgent] {
            let rewritten = run_hook(mode, &message);
            assert!(
                !rewritten.contains("Example Model"),
                "{mode:?} must strip the versioned model trailer: {rewritten}"
            );
            assert!(
                rewritten.contains("Dana Reviewer <12345678+dana@users.noreply.github.com>"),
                "{mode:?} must keep a GitHub-noreply human: {rewritten}"
            );
            assert!(
                rewritten.contains("Dana 2.0 Reviewer <dana@example.com>"),
                "{mode:?} must keep a human whose name contains a number: {rewritten}"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn the_hook_runs_under_macos_bin_sh_and_bash() {
        // macOS ships /bin/sh and /bin/bash as Bash 3.2, so the script must
        // stay POSIX: no bash-4-only syntax, and the trailer pattern rides
        // sed -E with POSIX character classes rather than GNU-only escapes.
        let message = format!("subject\n\n{MODEL_TRAILER}{HUMAN_TRAILER}");
        let mut ran = 0usize;
        for shell in ["/bin/sh", "/bin/bash"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let msg = dir.path().join("COMMIT_EDITMSG");
            std::fs::write(&msg, &message).unwrap();
            let script = dir.path().join("hook");
            std::fs::write(&script, hook_script(CommitAttribution::Strip)).unwrap();
            let status = std::process::Command::new(shell)
                .arg(&script)
                .arg(&msg)
                .status()
                .expect("shell must run");
            assert!(status.success(), "{shell} must run the hook: {status}");
            let rewritten = std::fs::read_to_string(&msg).unwrap();
            assert!(!rewritten.contains("GPT"), "{shell}: {rewritten}");
            assert!(rewritten.contains("Dana Reviewer"), "{shell}: {rewritten}");
            ran += 1;
        }
        assert!(ran > 0, "no POSIX shell found to run the hook");
    }

    #[test]
    fn strips_the_model_trailer_and_keeps_the_human_one() {
        let message = format!("subject\n\nbody\n\n{MODEL_TRAILER}{HUMAN_TRAILER}");
        let rewritten = run_hook(CommitAttribution::Strip, &message);
        assert!(!rewritten.contains("GPT"), "{rewritten}");
        assert!(rewritten.contains("Dana Reviewer"), "{rewritten}");
        assert!(
            !rewritten.contains("OxAgent"),
            "strip mode must not append a trailer: {rewritten}"
        );
    }

    #[test]
    fn oxagent_mode_appends_the_platform_trailer_once() {
        let message = format!("subject\n\nbody\n\n{MODEL_TRAILER}");
        let rewritten = run_hook(CommitAttribution::OxAgent, &message);
        assert!(!rewritten.contains("GPT"), "{rewritten}");
        assert_eq!(
            rewritten.matches("Co-Authored-By: OxAgent").count(),
            1,
            "{rewritten}"
        );
    }

    #[test]
    fn oxagent_mode_keeps_a_single_oxagent_trailer_instead_of_duplicating() {
        let message = format!("subject\n\nbody\n\n{OXAGENT_TRAILER}\n");
        let rewritten = run_hook(CommitAttribution::OxAgent, &message);
        assert_eq!(
            rewritten.matches("Co-Authored-By: OxAgent").count(),
            1,
            "{rewritten}"
        );
    }

    #[test]
    fn a_message_without_trailers_is_untouched_in_strip_mode() {
        let rewritten = run_hook(CommitAttribution::Strip, "subject\n\nbody\n");
        assert_eq!(rewritten, "subject\n\nbody\n");
    }

    #[test]
    fn a_missing_message_file_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("hook");
        std::fs::write(&script, hook_script(CommitAttribution::OxAgent)).unwrap();
        let status = std::process::Command::new("sh")
            .arg(&script)
            .arg(dir.path().join("absent"))
            .status()
            .expect("sh must run");
        assert!(status.success());
    }

    #[test]
    fn installer_writes_updates_and_removes_only_its_own_hook() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("repo");
        std::fs::create_dir_all(workspace.join(".git/hooks")).unwrap();

        ensure_commit_attribution_hook(&workspace, CommitAttribution::OxAgent);
        let path = workspace.join(".git/hooks/prepare-commit-msg");
        let installed = std::fs::read_to_string(&path).unwrap();
        assert!(installed.contains(HOOK_SENTINEL));
        assert!(installed.contains("mode=oxagent"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0);
        }

        // Re-install with a new mode rewrites in place.
        ensure_commit_attribution_hook(&workspace, CommitAttribution::Strip);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("mode=strip"));

        // `off` removes the managed hook.
        ensure_commit_attribution_hook(&workspace, CommitAttribution::Off);
        assert!(!path.exists());

        // A foreign hook is never clobbered, in either direction.
        std::fs::write(&path, "#!/bin/sh\n# mine\nexit 0\n").unwrap();
        ensure_commit_attribution_hook(&workspace, CommitAttribution::OxAgent);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "#!/bin/sh\n# mine\nexit 0\n"
        );
        ensure_commit_attribution_hook(&workspace, CommitAttribution::Off);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "#!/bin/sh\n# mine\nexit 0\n"
        );
    }

    #[test]
    fn installer_resolves_a_gitfile_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("linked");
        std::fs::create_dir_all(&workspace).unwrap();
        let git_dir = dir.path().join("real.git");
        std::fs::create_dir_all(git_dir.join("hooks")).unwrap();
        std::fs::write(
            workspace.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();

        ensure_commit_attribution_hook(&workspace, CommitAttribution::OxAgent);
        let installed = std::fs::read_to_string(git_dir.join("hooks/prepare-commit-msg")).unwrap();
        assert!(installed.contains(HOOK_SENTINEL));
    }

    #[test]
    fn a_non_repository_workspace_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        ensure_commit_attribution_hook(dir.path(), CommitAttribution::OxAgent);
        assert!(!dir.path().join(".git").exists());
    }
}
