//! Per-workspace runtime-state directory (`.oxagent/`) and its rename-window
//! migration.
//!
//! OxAgent keeps durable per-workspace state under `<workspace>/.oxagent/`:
//! the shadow checkpoint repo (`checkpoints-git/`), tool-output spool
//! (`spool/`), curated project memory (`project-memory.md`), canvas artifacts
//! (`canvas/`), and attachment uploads. Before the 0.4.0 rename this directory
//! was named `.oxmark/`; [`migrate_workspace_state_dir`] moves it lazily so an
//! existing workspace keeps its checkpoint history, spooled outputs, and
//! memory across the rename.
//!
//! Migration contract (the 0.4.0 changelog entry):
//! * `.oxmark/` present, `.oxagent/` absent → atomic same-volume rename.
//! * Both present (old and new binaries ran on one workspace) → **new wins**;
//!   the legacy dir is left untouched except for the one durable artifact —
//!   if `.oxmark/project-memory.md` exists and the live dir has none, it is
//!   copied across so a model-curated file cannot be stranded behind the
//!   stale name. Everything else (spool, checkpoints, canvas) is
//!   regenerable cache. Never merged, never deleted.
//! * Only `.oxagent/` → no-op.

use std::path::Path;

/// The active per-workspace runtime-state directory name.
pub const WORKSPACE_STATE_DIR: &str = ".oxagent";

/// The pre-0.4.0 name, migrated lazily by [`migrate_workspace_state_dir`].
pub const LEGACY_WORKSPACE_STATE_DIR: &str = ".oxmark";

/// `<workspace>/.oxagent/` for the given workspace root.
pub fn workspace_state_dir(workspace: &Path) -> std::path::PathBuf {
    workspace.join(WORKSPACE_STATE_DIR)
}

/// Whether a workspace-relative path lives inside the runtime-state directory
/// (any path component equals [`WORKSPACE_STATE_DIR`]). Harness bookkeeping —
/// spooled output, ledger/report runs under `experiments/`, canvas artifacts —
/// is not shipped source: signals that classify a run's touched files must
/// exclude it or a pure bookkeeping write reads as a source edit.
pub fn is_harness_artifact_path(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .any(|component| component.as_os_str().to_str() == Some(WORKSPACE_STATE_DIR))
}

/// The tool-result spool for a workspace: `<workspace>/.oxagent/spool/`, where
/// a truncated tool result's full output is kept for the model to `read` back.
pub fn spool_dir(workspace: &Path) -> std::path::PathBuf {
    workspace_state_dir(workspace).join("spool")
}

/// The primary working tree for `workspace` when it is a linked git worktree,
/// else `workspace` itself.
///
/// A linked worktree carries a `.git` *file* pointing at the primary repo's
/// `worktrees/<name>` gitdir, so the primary root is two levels up from it.
/// Resolution is pure path arithmetic on that pointer — no `git` subprocess on
/// a context-build path — and a missing, unreadable, or malformed pointer
/// resolves to `workspace` itself rather than guessing.
pub fn primary_workspace_root(workspace: &Path) -> std::path::PathBuf {
    let Some(gitdir) = worktree_admin_gitdir(workspace) else {
        return workspace.to_path_buf();
    };
    // <primary>/.git/worktrees/<name> → the worktrees dir → the repo's `.git`
    // dir → the primary working tree.
    let Some(repo_git_dir) = gitdir.parent().and_then(Path::parent) else {
        return workspace.to_path_buf();
    };
    let Some(primary) = repo_git_dir.parent() else {
        return workspace.to_path_buf();
    };
    primary.to_path_buf()
}

/// The `worktrees/<name>` gitdir a linked worktree's `.git` pointer names,
/// else `None`.
///
/// Repository attachment points are durable — the pointer is absolute and
/// survives a move of the checkout that made it — so a bare
/// `strip_prefix("gitdir:")` is not enough to trust: this requires the
/// resolved path to sit under a `worktrees` directory, which is the shape
/// every git worktree admin record has and the shape a stray pointer (or one
/// a sandboxed child wrote) does not.
fn worktree_admin_gitdir(workspace: &Path) -> Option<std::path::PathBuf> {
    let pointer = std::fs::read_to_string(workspace.join(".git")).ok()?;
    let gitdir = pointer
        .trim()
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let gitdir = Path::new(gitdir);
    let absolute = if gitdir.is_absolute() {
        gitdir.to_path_buf()
    } else {
        workspace.join(gitdir)
    };
    let is_admin_entry = absolute
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "worktrees");
    is_admin_entry.then_some(absolute)
}

/// The git state directories a **linked worktree** keeps outside its own tree.
///
/// A sandboxed command may only reach the workspace, so a child working in a
/// linked worktree could not see its repository at all: `git status` answered
/// `fatal: not a git repository: (null)` because the admin dir
/// (`<primary>/.git/worktrees/<name>`) and the common dir it points at
/// (objects, refs, config) both live outside the grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRepositoryDirs {
    /// `<primary>/.git/worktrees/<name>` — HEAD, index, and the admin record.
    pub gitdir: std::path::PathBuf,
    /// The repository's common dir (`<primary>/.git`) holding the object
    /// store, refs, and config the worktree shares.
    pub common_dir: std::path::PathBuf,
}

/// Resolve the git state a linked worktree keeps outside its own tree, for a
/// caller that must grant reach to it (the sandbox profile builders).
///
/// Returns `None` for an ordinary repository — `.git` is then a directory
/// inside the workspace, already covered by the workspace grant — and for any
/// pointer that fails the shape checks below. Every check is a refusal of
/// something a confined child could otherwise turn into a wider grant by
/// rewriting its own `.git` file:
///
/// * the pointer must name a `worktrees/<name>` admin dir ([`worktree_admin_gitdir`]),
/// * both directories must exist,
/// * the common dir must be named `.git` and carry an `objects` subdirectory,
/// * neither may be the workspace itself or a filesystem ancestor of it.
pub fn linked_repository_dirs(workspace: &Path) -> Option<LinkedRepositoryDirs> {
    let gitdir = worktree_admin_gitdir(workspace)?;
    if !gitdir.is_dir() {
        return None;
    }
    // `commondir` is relative to the admin dir (`../..` for an ordinary
    // worktree); its absence means the admin dir is its own common dir.
    let common_dir = match std::fs::read_to_string(gitdir.join("commondir")) {
        Ok(pointer) => {
            let pointer = pointer.trim();
            if pointer.is_empty() {
                return None;
            }
            let path = Path::new(pointer);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                gitdir.join(path)
            }
        }
        Err(_) => gitdir.clone(),
    };
    // Normalize before validating: a `commondir` of `../..` ends in traversal
    // segments, and `file_name()` is `None` for such a path even though the
    // directory it names is the repository's `.git`.
    let common_dir = normalize_lexically(&common_dir);
    let gitdir = normalize_lexically(&gitdir);
    if !common_dir.is_dir()
        || common_dir.file_name().is_none_or(|name| name != ".git")
        || !common_dir.join("objects").is_dir()
    {
        return None;
    }
    // A grant on the workspace's own ancestor would hand back everything the
    // workspace rule deliberately scopes.
    if workspace.starts_with(&common_dir) || workspace.starts_with(&gitdir) {
        return None;
    }
    Some(LinkedRepositoryDirs { gitdir, common_dir })
}

/// Collapse `.` and `..` components without touching the filesystem, so a
/// `commondir` of `../..` yields the path git would use rather than one
/// carrying traversal segments a sandbox profile cannot express.
fn normalize_lexically(path: &Path) -> std::path::PathBuf {
    let mut normalized = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// The project-memory file to READ for `workspace`: its own, else the primary
/// tree's when this workspace is a linked worktree that has never been given
/// one of its own.
///
/// The instruction tiers follow a worktree for free — they are repo
/// ancestors — but a workspace-scoped file does not, so a swarm child or a
/// loop runner cut into `.worktrees/` would otherwise start every run with no
/// curated memory while inheriting everything else. An own file always wins:
/// the worktree's memory is the operator's to write, not the parent's to
/// overwrite.
pub fn inherited_project_memory_path(workspace: &Path) -> std::path::PathBuf {
    let own = workspace_state_dir(workspace).join(PROJECT_MEMORY_FILE);
    if own.is_file() {
        return own;
    }
    let primary = primary_workspace_root(workspace);
    if primary == workspace {
        return own;
    }
    let inherited = workspace_state_dir(&primary).join(PROJECT_MEMORY_FILE);
    if inherited.is_file() {
        return inherited;
    }
    own
}

/// The project-memory file name inside the runtime-state directory.
pub const PROJECT_MEMORY_FILE: &str = "project-memory.md";

/// Whether `path` — absolute, or relative to `workspace` — names a file inside
/// the tool-result spool.
///
/// Both the read tool and the truncation sites classify with this predicate: a
/// spool file *is* the overflow copy of an earlier truncation, so serving a
/// read of one through the inline cap would cap it again and spool a copy of
/// the copy. Classification is by location, not existence: the literal prefix
/// check needs no filesystem access, and the canonical comparison beside it
/// covers the spellings that differ (`/var` vs `/private/var` on macOS, a
/// symlinked workspace, a relative call argument).
pub fn is_spool_path(workspace: &Path, path: &Path) -> bool {
    let spool = spool_dir(workspace);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    if candidate.starts_with(&spool) {
        return true;
    }
    match (spool.canonicalize(), candidate.canonicalize()) {
        (Ok(spool), Ok(candidate)) => candidate.starts_with(spool),
        _ => false,
    }
}

/// Migrate a legacy `.oxmark/` workspace-state directory to `.oxagent/`.
///
/// Returns `true` when a rename happened, `false` when nothing needed moving.
/// The both-dirs case keeps the new directory as authoritative and salvages
/// curated project memory (see the module contract). Errors are returned, not
/// swallowed — callers decide whether the surface is best-effort (run start)
/// or fatal.
pub fn migrate_workspace_state_dir(workspace: &Path) -> std::io::Result<bool> {
    let legacy = workspace.join(LEGACY_WORKSPACE_STATE_DIR);
    let current = workspace.join(WORKSPACE_STATE_DIR);
    if !legacy.is_dir() {
        return Ok(false);
    }
    if !current.is_dir() {
        std::fs::rename(&legacy, &current)?;
        return Ok(true);
    }
    // Both present: the new dir wins. Salvage the one durable artifact.
    let source = legacy.join("project-memory.md");
    let target = current.join("project-memory.md");
    if source.is_file() && !target.exists() {
        std::fs::copy(&source, &target)?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A workspace laid out like a linked worktree of `primary`: a `.git`
    /// *file* pointing at `<primary>/.git/worktrees/<name>`.
    fn worktree_of(primary: &Path, name: &str) -> std::path::PathBuf {
        let gitdir = primary.join(".git").join("worktrees").join(name);
        std::fs::create_dir_all(&gitdir).unwrap();
        let workspace = primary.join(".worktrees").join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        workspace
    }

    #[test]
    fn primary_root_resolves_a_linked_worktree_to_its_repo() {
        let primary = tempfile::tempdir().unwrap();
        let workspace = worktree_of(primary.path(), "insights");
        assert_eq!(primary_workspace_root(&workspace), primary.path());
    }

    #[test]
    fn primary_root_leaves_an_ordinary_workspace_alone() {
        let workspace = tempfile::tempdir().unwrap();
        assert_eq!(primary_workspace_root(workspace.path()), workspace.path());
    }

    #[test]
    fn primary_root_tolerates_a_malformed_pointer() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join(".git"), "not a pointer").unwrap();
        assert_eq!(primary_workspace_root(workspace.path()), workspace.path());
    }

    #[test]
    fn a_worktree_without_its_own_memory_inherits_the_primary_trees() {
        let primary = tempfile::tempdir().unwrap();
        let workspace = worktree_of(primary.path(), "child");
        let memory = workspace_state_dir(primary.path()).join(PROJECT_MEMORY_FILE);
        std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
        std::fs::write(&memory, "# Inherited\n\n- the primary tree's rule").unwrap();

        assert_eq!(
            inherited_project_memory_path(&workspace),
            memory,
            "a worktree with no memory of its own reads the primary tree's"
        );
    }

    #[test]
    fn a_worktrees_own_memory_always_wins() {
        let primary = tempfile::tempdir().unwrap();
        let workspace = worktree_of(primary.path(), "child");
        for root in [primary.path(), workspace.as_path()] {
            let memory = workspace_state_dir(root).join(PROJECT_MEMORY_FILE);
            std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
            std::fs::write(&memory, format!("# From {}\n", root.display())).unwrap();
        }
        assert_eq!(
            inherited_project_memory_path(&workspace),
            workspace_state_dir(&workspace).join(PROJECT_MEMORY_FILE),
            "the operator's own file must not be shadowed by the parent's"
        );
    }

    #[test]
    fn a_worktree_with_neither_file_resolves_to_its_own_path() {
        let primary = tempfile::tempdir().unwrap();
        let workspace = worktree_of(primary.path(), "child");
        assert_eq!(
            inherited_project_memory_path(&workspace),
            workspace_state_dir(&workspace).join(PROJECT_MEMORY_FILE)
        );
    }

    #[test]
    fn harness_artifact_paths_are_recognized_at_any_depth() {
        assert!(is_harness_artifact_path(".oxagent/spool/s1/call_1.txt"));
        assert!(is_harness_artifact_path(
            ".oxagent/experiments/runs/r/ledger.jsonl"
        ));
        assert!(is_harness_artifact_path("sub/.oxagent/project-memory.md"));
        assert!(!is_harness_artifact_path("src/main.rs"));
        assert!(!is_harness_artifact_path("src/.oxagent-like/neighbor.rs"));
        assert!(!is_harness_artifact_path("oxmark.txt"));
    }

    #[test]
    fn moves_legacy_dir_when_current_absent() {
        let ws = tempfile::tempdir().unwrap();
        let legacy = ws.path().join(LEGACY_WORKSPACE_STATE_DIR);
        std::fs::create_dir_all(legacy.join("spool/s1")).unwrap();
        std::fs::write(legacy.join("project-memory.md"), "memory").unwrap();

        assert!(migrate_workspace_state_dir(ws.path()).unwrap());
        assert!(!legacy.exists());
        let moved = ws.path().join(WORKSPACE_STATE_DIR);
        assert!(moved.is_dir());
        assert_eq!(
            std::fs::read_to_string(moved.join("project-memory.md")).unwrap(),
            "memory"
        );
        // Second call is a no-op.
        assert!(!migrate_workspace_state_dir(ws.path()).unwrap());
    }

    #[test]
    fn both_dirs_case_wins_new_but_salvages_project_memory() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join(LEGACY_WORKSPACE_STATE_DIR)).unwrap();
        std::fs::create_dir_all(ws.path().join(WORKSPACE_STATE_DIR)).unwrap();
        std::fs::write(
            ws.path()
                .join(LEGACY_WORKSPACE_STATE_DIR)
                .join("old-file.txt"),
            "old",
        )
        .unwrap();
        std::fs::write(
            ws.path()
                .join(LEGACY_WORKSPACE_STATE_DIR)
                .join("project-memory.md"),
            "curated memory",
        )
        .unwrap();

        assert!(!migrate_workspace_state_dir(ws.path()).unwrap());
        // The legacy dir is untouched…
        assert!(ws.path().join(LEGACY_WORKSPACE_STATE_DIR).exists());
        assert!(ws
            .path()
            .join(LEGACY_WORKSPACE_STATE_DIR)
            .join("old-file.txt")
            .exists());
        // …but the durable artifact was salvaged into the live dir.
        assert_eq!(
            std::fs::read_to_string(
                ws.path()
                    .join(WORKSPACE_STATE_DIR)
                    .join("project-memory.md")
            )
            .unwrap(),
            "curated memory"
        );
    }

    #[test]
    fn spool_paths_are_recognized_in_both_spellings() {
        let ws = tempfile::tempdir().unwrap();
        let session_dir = spool_dir(ws.path()).join("s1");
        std::fs::create_dir_all(&session_dir).unwrap();
        let spool_file = session_dir.join("call-1.txt");
        std::fs::write(&spool_file, "full output").unwrap();

        assert!(is_spool_path(ws.path(), &spool_file));
        assert!(is_spool_path(
            ws.path(),
            std::path::Path::new(".oxagent/spool/s1/call-1.txt")
        ));
        // The workspace spelling may differ from the resolved one (macOS
        // `/var` vs `/private/var`): the canonical comparison still matches.
        assert_eq!(
            spool_dir(ws.path()),
            ws.path().join(".oxagent").join("spool")
        );

        // Other workspace state and ordinary source files are not spool reads;
        // a spool path that does not exist yet still classifies as one
        // (classification is by location, not existence).
        std::fs::write(ws.path().join(".oxagent/project-memory.md"), "memory").unwrap();
        assert!(!is_spool_path(
            ws.path(),
            std::path::Path::new(".oxagent/project-memory.md")
        ));
        assert!(!is_spool_path(
            ws.path(),
            std::path::Path::new("src/main.rs")
        ));
        assert!(is_spool_path(
            ws.path(),
            std::path::Path::new(".oxagent/spool/s1/missing.txt")
        ));
    }

    #[test]
    fn both_dirs_case_never_overwrites_live_project_memory() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join(LEGACY_WORKSPACE_STATE_DIR)).unwrap();
        std::fs::create_dir_all(ws.path().join(WORKSPACE_STATE_DIR)).unwrap();
        std::fs::write(
            ws.path()
                .join(LEGACY_WORKSPACE_STATE_DIR)
                .join("project-memory.md"),
            "stale memory",
        )
        .unwrap();
        std::fs::write(
            ws.path()
                .join(WORKSPACE_STATE_DIR)
                .join("project-memory.md"),
            "live memory",
        )
        .unwrap();

        assert!(!migrate_workspace_state_dir(ws.path()).unwrap());
        assert_eq!(
            std::fs::read_to_string(
                ws.path()
                    .join(WORKSPACE_STATE_DIR)
                    .join("project-memory.md")
            )
            .unwrap(),
            "live memory"
        );
    }

    #[test]
    fn fresh_workspace_is_a_no_op() {
        let ws = tempfile::tempdir().unwrap();
        assert!(!migrate_workspace_state_dir(ws.path()).unwrap());
        assert!(workspace_state_dir(ws.path())
            .to_string_lossy()
            .ends_with(".oxagent"));
    }

    /// A workspace laid out like a real linked worktree: the admin dir under
    /// `<primary>/.git/worktrees/<name>`, a `commondir` of `../..` pointing back
    /// at the shared `.git`, and an object store where git expects one.
    fn linked_worktree_of(primary: &Path, name: &str) -> std::path::PathBuf {
        let git_dir = primary.join(".git");
        std::fs::create_dir_all(git_dir.join("objects")).unwrap();
        std::fs::create_dir_all(git_dir.join("refs")).unwrap();
        std::fs::write(git_dir.join("config"), "[core]\n").unwrap();
        let gitdir = git_dir.join("worktrees").join(name);
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        let workspace = primary.join(".worktrees").join(name);
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        workspace
    }

    #[test]
    fn linked_repository_dirs_resolves_the_admin_and_common_dirs() {
        // The sandbox grants only the workspace, so a linked worktree's git
        // could not reach a repository whose admin dir and object store live in
        // the primary checkout — `git status` answered "not a git repository".
        let primary = tempfile::tempdir().unwrap();
        let workspace = linked_worktree_of(primary.path(), "child");

        let dirs = linked_repository_dirs(&workspace).expect("a linked worktree resolves");

        assert_eq!(
            dirs.gitdir,
            primary.path().join(".git").join("worktrees").join("child")
        );
        // `commondir` is `../..`, so the shared git dir is the repo's `.git` —
        // the objects and refs every git command reads.
        assert_eq!(dirs.common_dir, primary.path().join(".git"));
    }

    #[test]
    fn linked_repository_dirs_ignores_an_ordinary_repository() {
        // `.git` is a directory inside the workspace: the workspace grant
        // already covers it, and widening the profile there would be pure risk.
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join(".git").join("objects")).unwrap();
        assert_eq!(linked_repository_dirs(workspace.path()), None);
    }

    #[test]
    fn linked_repository_dirs_refuses_a_pointer_without_a_worktrees_shape() {
        // The pointer file is inside the workspace, so the model can write it.
        // A grant taken from an unvalidated pointer would hand a confined child
        // whatever directory the pointer names — `/` included.
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("elsewhere").join("objects")).unwrap();
        std::fs::write(workspace.path().join(".git"), "gitdir: /\n").unwrap();
        assert_eq!(linked_repository_dirs(workspace.path()), None);

        std::fs::write(
            workspace.path().join(".git"),
            format!("gitdir: {}\n", workspace.path().join("elsewhere").display()),
        )
        .unwrap();
        assert_eq!(linked_repository_dirs(workspace.path()), None);
    }

    #[test]
    fn linked_repository_dirs_refuses_a_common_dir_without_an_object_store() {
        // A `commondir` naming a directory that is not a git dir would be a
        // read+write grant on an arbitrary tree; require the object store that
        // makes it a repository.
        let primary = tempfile::tempdir().unwrap();
        let workspace = linked_worktree_of(primary.path(), "child");
        std::fs::remove_dir_all(primary.path().join(".git").join("objects")).unwrap();
        assert_eq!(linked_repository_dirs(&workspace), None);
    }

    #[test]
    fn linked_repository_dirs_refuses_a_grant_that_covers_the_workspace() {
        // A common dir that *contains* the workspace would re-grant everything
        // the workspace rule deliberately scopes — refuse rather than widen.
        let primary = tempfile::tempdir().unwrap();
        let git_dir = primary.path().join(".git");
        std::fs::create_dir_all(git_dir.join("objects")).unwrap();
        let gitdir = git_dir.join("worktrees").join("child");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        // A workspace nested inside the shared `.git`.
        let workspace = git_dir.join("nested-workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();

        assert_eq!(linked_repository_dirs(&workspace), None);
    }
}
