//! The instruction-file name sets, in one place.
//!
//! Two consumers share these lists and they must never drift:
//!
//! - `crates/agent/src/context.rs` *injects* the files into the workspace brief
//!   (root tier first-match-wins, then per-directory files on demand), and
//! - `crates/tools/src/builtin/workspace.rs` *guards* writes to the files whose
//!   content becomes standing instructions a later run obeys.
//!
//! When the guard kept its own literal list, a file the injector happily read
//! as instructions (`.cursorrules`) was writable with no operator decision —
//! the durable-write boundary leaked through the one file it did not name.
//! Both sides now read the names from here, so adding an instruction filename
//! updates the read path and the write path together.
//!
//! `README.md` is deliberately outside [`DURABLE_INSTRUCTION_FILES`] even
//! though the injector reads it as a last-resort root tier: READMEs are
//! documentation, and a repository carrying no real instruction file is the
//! common case. Gating them would charge an approval to every ordinary docs
//! edit in every such project, which is exactly the friction that trains a
//! model to route around a guard. The durable set covers the files an operator
//! creates *to instruct the agent*.

use std::path::Path;

/// Root instruction candidates, first-match-wins: the first non-empty file is
/// injected as the workspace's root tier, so a project with both `AGENTS.md`
/// and `README.md` injects only the `AGENTS.md` content.
pub const ROOT_INSTRUCTION_FILES: [&str; 3] = ["AGENTS.md", ".cursorrules", "README.md"];

/// Per-directory instruction candidates: unlike the root list, every matching
/// file in the walked subdirectories is injected (a monorepo's module-level
/// conventions must all reach the model). `README.md` is deliberately absent —
/// see the module docs.
pub const NESTED_INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", ".cursorrules"];

/// Filenames whose content always becomes standing instructions, wherever they
/// appear. A write to one of these changes what every later run is told.
pub const DURABLE_INSTRUCTION_FILES: [&str; 3] = ["AGENTS.md", "SKILL.md", ".cursorrules"];

/// Directory holding the model-curated project memory file.
pub const PROJECT_MEMORY_DIR: &str = ".oxagent";

/// Filename of the model-curated project memory file.
pub const PROJECT_MEMORY_FILE: &str = "project-memory.md";

/// Workspace-relative path of the project memory file.
pub const PROJECT_MEMORY_REL: &str = ".oxagent/project-memory.md";

/// Whether `name` (a bare filename, any case) is a durable instruction file.
fn is_durable_instruction_file_name(name: &str) -> bool {
    DURABLE_INSTRUCTION_FILES
        .iter()
        .any(|durable| name.eq_ignore_ascii_case(durable))
}

/// Whether `path` is the project memory file: `project-memory.md` directly
/// inside an `.oxagent` directory. The parent check is what keeps an unrelated
/// `docs/project-memory.md` out of the gate. Public for the write-side venue
/// gate, which routes the memory file to the operator-decision path wherever it
/// sits — it is the agent's own working notes, never pull-request material.
pub fn is_project_memory_path(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(PROJECT_MEMORY_FILE))
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.eq_ignore_ascii_case(PROJECT_MEMORY_DIR))
}

/// Whether a write to `path` changes durable standing instructions.
///
/// `user_instructions_file` is the operator's configured user tier
/// (`[agent.loop] user_instructions_file`, `~/.agents/AGENTS.md` by default).
/// It is matched by path and by canonical path, because the file usually lives
/// outside the workspace and is written through a path the operator configured.
pub fn is_durable_instruction_path(path: &Path, user_instructions_file: Option<&Path>) -> bool {
    let named = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_durable_instruction_file_name);
    named
        || is_project_memory_path(path)
        || user_instructions_file.is_some_and(|target| {
            path == target || target.canonicalize().is_ok_and(|resolved| path == resolved)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_nested_list_is_a_subset_of_the_root_list() {
        // A nested candidate the root list does not know would be injected but
        // never attributed; the reverse means a root-only fallback leaked into
        // the per-directory walk.
        for name in NESTED_INSTRUCTION_FILES {
            assert!(
                ROOT_INSTRUCTION_FILES.contains(&name),
                "{name} is nested-only"
            );
        }
    }

    #[test]
    fn every_nested_name_is_a_durable_write() {
        // The leak this module exists to close: a file the injector reads as
        // instructions must not be writable without an operator decision.
        for name in NESTED_INSTRUCTION_FILES {
            assert!(
                is_durable_instruction_file_name(name),
                "{name} is injectable but unguarded"
            );
        }
        assert!(is_durable_instruction_file_name("SKILL.md"));
    }

    #[test]
    fn cursorrules_is_durable_at_any_depth_and_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("src").join(".cursorrules");
        assert!(is_durable_instruction_path(&nested, None));
        let upper = dir.path().join("AGENTS.MD");
        assert!(is_durable_instruction_path(&upper, None));
    }

    #[test]
    fn a_readme_is_documentation_and_stays_free_even_as_the_root_tier() {
        // The injector reads a root README when nothing outranks it, but a
        // README is the project's documentation: an ordinary docs edit in a
        // repository without AGENTS.md/.cursorrules must not need a decision.
        let dir = tempfile::tempdir().unwrap();
        let root_readme = dir.path().join("README.md");
        fs::write(&root_readme, "# Docs\n").unwrap();
        assert!(!is_durable_instruction_path(&root_readme, None));
        assert!(!is_durable_instruction_path(
            &dir.path().join("docs").join("README.md"),
            None
        ));
    }

    #[test]
    fn project_memory_is_matched_by_shape_not_by_name_alone() {
        let memory = Path::new(".oxagent/project-memory.md");
        assert!(is_durable_instruction_path(memory, None));
        // Same filename, wrong directory: prose, not the injected memory.
        let doc = Path::new("docs/project-memory.md");
        assert!(!is_durable_instruction_path(doc, None));
    }

    #[test]
    fn the_configured_user_tier_is_durable_wherever_it_lives() {
        let tier = Path::new("/home/operator/.agents/AGENTS.md");
        assert!(is_durable_instruction_path(tier, Some(tier)));
        // The tier path is what matches, not "any file while a tier exists".
        assert!(!is_durable_instruction_path(
            Path::new("/tmp/whatever.md"),
            Some(tier)
        ));
        // A file the operator points the tier at is the tier, by path.
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("TEAM-NOTES.md");
        fs::write(&custom, "# Team\n").unwrap();
        assert!(is_durable_instruction_path(&custom, Some(&custom)));
    }
}
