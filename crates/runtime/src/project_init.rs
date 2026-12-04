//! Project-doc scaffolding.
//!
//! `/init` analyzes the workspace and generates a tailored AGENTS.md context
//! file — the deep-instruction file the agent loads on every context build.
//! The scaffold is written only when no AGENTS.md exists (operator content is
//! never overwritten); the operator edits it to taste afterwards. Detection
//! is manifest-driven and pure, so the stack report and the rendered doc are
//! trivially testable.

use std::path::Path;

use shared::error::{Error, Result};

/// Everything `/init` learns about the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetectedStack {
    /// Project name: README first heading, else the manifest name, else the
    /// directory name.
    pub name: Option<String>,
    /// Human-readable stack lines, e.g. `Rust (Cargo workspace)`.
    pub stack: Vec<String>,
    /// Suggested test command, e.g. `cargo test`.
    pub test_command: Option<String>,
    /// Suggested build command, e.g. `cargo build`.
    pub build_command: Option<String>,
    /// Suggested run command when the manifest advertises one.
    pub run_command: Option<String>,
    /// Whether the workspace is a git repository.
    pub is_git: bool,
}

/// Outcome of [`scaffold_agents_md`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaffoldOutcome {
    /// True when the file was created, false when it already existed.
    pub written: bool,
    /// The AGENTS.md path (exists either way).
    pub path: String,
}

/// Detect the project stack from the workspace root's manifests. Pure: no
/// side effects, no interpreter probing — the scaffold only states what the
/// files declare.
pub fn detect_stack(workspace: &Path) -> DetectedStack {
    let mut detected = DetectedStack {
        is_git: workspace.join(".git").is_dir(),
        ..DetectedStack::default()
    };

    if let Some((name, build, test, run)) = detect_cargo(workspace) {
        detected.stack.push(format!(
            "Rust{} — build with `{build}`, test with `{test}`",
            if name.is_some() {
                " (Cargo)"
            } else {
                " (Cargo workspace)"
            }
        ));
        detected.name = detected.name.or(name);
        detected.build_command = detected.build_command.or(Some(build));
        detected.test_command = detected.test_command.or(Some(test));
        detected.run_command = detected.run_command.or(run);
    }
    if let Some((name, build, test, run)) = detect_node(workspace) {
        detected.stack.push(format!(
            "Node.js — build with `{build}`, test with `{test}`"
        ));
        detected.name = detected.name.or(name);
        detected.build_command = detected.build_command.or(Some(build));
        detected.test_command = detected.test_command.or(Some(test));
        detected.run_command = detected.run_command.or(run);
    }
    if let Some((name, test)) = detect_python(workspace) {
        detected.stack.push(format!(
            "Python{} — run scripts with `uv run`, test with `{test}`",
            name.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()
        ));
        detected.name = detected.name.or(name);
        detected.test_command = detected.test_command.or(Some(test));
    }
    if let Some((module, build, test)) = detect_go(workspace) {
        detected.stack.push(format!(
            "Go ({module}) — build with `{build}`, test with `{test}`"
        ));
        detected.build_command = detected.build_command.or(Some(build));
        detected.test_command = detected.test_command.or(Some(test));
    }

    if detected.stack.is_empty() {
        detected
            .stack
            .push("No build tool detected — plain files.".to_string());
    }
    detected.name = detected
        .name
        .or_else(|| readme_title(workspace))
        .or_else(|| {
            workspace
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
    detected
}

fn detect_cargo(workspace: &Path) -> Option<(Option<String>, String, String, Option<String>)> {
    let manifest = std::fs::read_to_string(workspace.join("Cargo.toml")).ok()?;
    let is_workspace = manifest.contains("[workspace]");
    let name = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("name = "))
        .and_then(|line| line.split('=').nth(1))
        .map(|value| value.trim().trim_matches('"').to_string())
        .filter(|name| !name.is_empty());
    let run = if is_workspace {
        None
    } else {
        name.as_ref().map(|_| "cargo run".to_string())
    };
    Some((
        name,
        "cargo build".to_string(),
        "cargo test".to_string(),
        run,
    ))
}

fn detect_node(workspace: &Path) -> Option<(Option<String>, String, String, Option<String>)> {
    let manifest = std::fs::read_to_string(workspace.join("package.json")).ok()?;
    let name = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("\"name\""))
        .and_then(|line| line.split(':').nth(1))
        .map(|value| value.trim().trim_matches(',').trim_matches('"').to_string())
        .filter(|name| !name.is_empty());
    let has_test = manifest.contains("\"test\"");
    let has_dev = manifest.contains("\"dev\"");
    let has_start = manifest.contains("\"start\"");
    let test = if has_test { "npm test" } else { "npm run test" }.to_string();
    let run = if has_dev {
        Some("npm run dev".to_string())
    } else if has_start {
        Some("npm start".to_string())
    } else {
        None
    };
    Some((name, "npm run build".to_string(), test, run))
}

fn detect_python(workspace: &Path) -> Option<(Option<String>, String)> {
    let manifest = std::fs::read_to_string(workspace.join("pyproject.toml")).ok()?;
    let name = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("name = "))
        .and_then(|line| line.split('=').nth(1))
        .map(|value| value.trim().trim_matches('"').to_string())
        .filter(|name| !name.is_empty());
    Some((name, "uv run pytest".to_string()))
}

fn detect_go(workspace: &Path) -> Option<(String, String, String)> {
    let manifest = std::fs::read_to_string(workspace.join("go.mod")).ok()?;
    let module = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("module "))
        .and_then(|line| line.split_whitespace().nth(1))
        .map(str::to_string)
        .unwrap_or_else(|| "module".to_string());
    Some((
        module,
        "go build ./...".to_string(),
        "go test ./...".to_string(),
    ))
}

/// First `# heading` in a README, if any — the natural project title.
fn readme_title(workspace: &Path) -> Option<String> {
    let readme = std::fs::read_to_string(workspace.join("README.md")).ok()?;
    readme
        .lines()
        .find(|line| line.trim_start().starts_with("# ") && !line.trim_start().starts_with("## "))
        .map(|line| {
            line.trim_start()
                .trim_start_matches("# ")
                .trim()
                .to_string()
        })
        .filter(|title| !title.is_empty())
}

/// Render the starter AGENTS.md for a detected stack. The shape mirrors
/// OxAgent's own AGENTS.md conventions (Stack / Build & Test / Conventions)
/// so the deep-instruction loader's users see a familiar layout.
pub fn render_agents_md(stack: &DetectedStack) -> String {
    let name = stack
        .name
        .as_deref()
        .unwrap_or("Project")
        .replace(['\n', '\r'], " ");
    let git = if stack.is_git {
        "\n- Git repository — keep commits focused; the agent never commits without approval."
    } else {
        ""
    };
    let build = stack
        .build_command
        .as_deref()
        .unwrap_or("(no build tool detected)");
    let test = stack
        .test_command
        .as_deref()
        .unwrap_or("(no test runner detected)");
    let run = stack
        .run_command
        .as_deref()
        .map(|cmd| format!("Run: `{cmd}`\n"))
        .unwrap_or_default();
    format!(
        "# {name}\n\
         \n\
         > Generated by oxagent `/init` from the detected project stack. Edit to fit.\n\
         \n\
         ## What This Is\n\
         \n\
         {}\n\
         \n\
         ## Stack\n\
         \n\
         {}\n\
         {}\n\
         \n\
         ## Build & Test\n\
         \n\
         ```bash\n\
         {build}\n\
         {test}\n\
         ```\n\
         \n\
                 {run}\
                 ## Conventions\n\
                 \n\
                 - The `.oxagent/` directory is OxAgent runtime state (checkpoints, spool, project memory) — generated, never committed. Keep it out of `git add -A`.\n\
                 - (fill in: code style, commit style, testing expectations, project layout)\n",
        name,
        stack.stack.join("\n"),
        git,
    )
}

/// Write the starter AGENTS.md when missing. Never overwrites an existing
/// file — operator content wins.
pub fn scaffold_agents_md(workspace: &Path) -> Result<ScaffoldOutcome> {
    let path = workspace.join("AGENTS.md");
    if path.exists() {
        return Ok(ScaffoldOutcome {
            written: false,
            path: path.display().to_string(),
        });
    }
    let stack = detect_stack(workspace);
    let content = render_agents_md(&stack);
    std::fs::write(&path, content)
        .map_err(|error| Error::Agent(format!("failed to write {}: {error}", path.display())))?;
    Ok(ScaffoldOutcome {
        written: true,
        path: path.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn cargo_workspace_detection() {
        let dir = tempdir().unwrap();
        let workspace = dir.path().join("proj");
        std::fs::create_dir_all(&workspace).unwrap();
        write(
            &workspace,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/one\"]\n",
        );
        let stack = detect_stack(&workspace);
        assert!(
            stack.stack.iter().any(|line| line.contains("Rust")),
            "{:?}",
            stack.stack
        );
        assert_eq!(stack.test_command.as_deref(), Some("cargo test"));
        assert_eq!(stack.build_command.as_deref(), Some("cargo build"));
        assert_eq!(stack.name.as_deref(), Some("proj"));
        assert_eq!(
            stack.run_command, None,
            "a workspace has no single run target"
        );
    }

    #[test]
    fn cargo_package_detection_reads_the_name() {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            "Cargo.toml",
            "[package]\nname = \"my-cli\"\nversion = \"0.1.0\"\n",
        );
        let stack = detect_stack(dir.path());
        assert_eq!(stack.name.as_deref(), Some("my-cli"));
        assert_eq!(stack.test_command.as_deref(), Some("cargo test"));
        assert_eq!(stack.run_command.as_deref(), Some("cargo run"));
    }

    #[test]
    fn node_detection_reads_scripts() {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            "package.json",
            r#"{"name": "web-app", "scripts": {"dev": "vite", "test": "vitest run", "build": "vite build"}}"#,
        );
        let stack = detect_stack(dir.path());
        assert!(stack.stack.iter().any(|line| line.contains("Node.js")));
        assert_eq!(stack.test_command.as_deref(), Some("npm test"));
        assert_eq!(stack.run_command.as_deref(), Some("npm run dev"));
    }

    #[test]
    fn python_detection_recommends_uv() {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            "pyproject.toml",
            "[project]\nname = \"analysis\"\n",
        );
        let stack = detect_stack(dir.path());
        assert!(stack.stack.iter().any(|line| line.contains("Python")));
        assert_eq!(stack.test_command.as_deref(), Some("uv run pytest"));
        assert_eq!(stack.name.as_deref(), Some("analysis"));
    }

    #[test]
    fn go_detection_reads_the_module_path() {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            "go.mod",
            "module github.com/example/worker\n\ngo 1.22\n",
        );
        let stack = detect_stack(dir.path());
        assert!(stack
            .stack
            .iter()
            .any(|line| line.contains("github.com/example/worker")));
        assert_eq!(stack.test_command.as_deref(), Some("go test ./..."));
    }

    #[test]
    fn empty_directory_falls_back_to_generic() {
        let dir = tempdir().unwrap();
        let stack = detect_stack(dir.path());
        assert!(stack
            .stack
            .iter()
            .any(|line| line.contains("No build tool")));
        assert!(stack.test_command.is_none());
        // The rendered doc still names the directory and stays useful.
        let doc = render_agents_md(&stack);
        assert!(doc.contains("## Stack"));
        assert!(doc.contains("## Build & Test"));
        assert!(doc.contains("(no build tool detected)"));
    }

    #[test]
    fn readme_title_comes_before_the_directory_name() {
        let dir = tempdir().unwrap();
        write(dir.path(), "README.md", "# Cool Benchmark Tool\n\nIntro.\n");
        let stack = detect_stack(dir.path());
        assert_eq!(stack.name.as_deref(), Some("Cool Benchmark Tool"));
    }

    #[test]
    fn scaffold_writes_only_when_missing() {
        let dir = tempdir().unwrap();
        write(dir.path(), "Cargo.toml", "[package]\nname = \"x\"\n");
        let first = scaffold_agents_md(dir.path()).unwrap();
        assert!(first.written);
        assert!(dir.path().join("AGENTS.md").exists());
        let content = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(content.contains("# x"));
        assert!(content.contains("cargo test"));

        // A second call must leave the file untouched.
        write(dir.path(), "AGENTS.md", "# Handwritten\n");
        let second = scaffold_agents_md(dir.path()).unwrap();
        assert!(!second.written);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "# Handwritten\n"
        );
    }

    #[test]
    fn rendered_doc_mentions_git_only_when_present() {
        let dir = tempdir().unwrap();
        write(dir.path(), "Cargo.toml", "[workspace]\nmembers = []\n");
        let plain = render_agents_md(&detect_stack(dir.path()));
        assert!(!plain.contains("Git repository"));
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let git = render_agents_md(&detect_stack(dir.path()));
        assert!(git.contains("Git repository"));
    }
}
