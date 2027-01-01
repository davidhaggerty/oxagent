//! Auto-lint after edits.
//!
//! After a successful `apply_patch` / `workspace_patch`, the changed files
//! are checked with a per-language linter run through the same sandboxed exec
//! path as `process_exec`. Syntax/compile errors land in the patch tool's
//! output immediately, so the model sees a broken edit on the same turn
//! instead of wasting iterations on tests that cannot run.
//!
//! Best-effort by design: a missing linter, a timeout, or a sandbox failure
//! skips that file silently (or reports the timeout) — a lint problem never
//! fails the patch that produced the change. Command selection mirrors
//! Zero-dependency syntax checks per language, only for
//! interpreters that actually resolve on the sandboxed child PATH.

use super::*;

use std::time::Duration;

/// Cap on the whole `[Lint]` section appended to a patch result.
const LINT_SECTION_CHARS: usize = 4000;
/// Per-command output kept. The tail is kept — errors land at the end.
const LINT_OUTPUT_CHARS: usize = 3000;
/// Cap on a single lint command's runtime.
const LINT_TIMEOUT_SECS: u64 = 30;
/// `cargo check` gets more headroom — it compiles, not just parses.
const CARGO_CHECK_TIMEOUT_SECS: u64 = 120;

/// `python3 -c` ast parse: syntax check without writing `__pycache__` next to
/// the edited file (a plain `py_compile` would litter the workspace).
const PY_AST_CHECK: &str = "import ast, sys; ast.parse(open(sys.argv[1], encoding='utf-8').read())";

/// Header shape mirrors a lint result so the model recognizes it.
const LINT_FIX_HEADER: &str = "# Fix any errors below, if possible.";

/// Why a failed lint run failed. `cargo check` resolves the dependency graph
/// before it compiles anything, so an unreachable registry — or a cache miss
/// under `--offline` — fails the run while the edited source is untouched
/// (the F-E2E-6 sibling: a child spent 15 of its 32 iterations inspecting
/// `~/.cargo` because a resolution failure arrived under the fix header).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LintFailure {
    /// Dependency resolution, registry or network: says nothing about the edit.
    NotVerified,
    /// A diagnostic about the edited source.
    Source,
}

/// Lines only a resolution/registry/network failure prints.
const RESOLUTION_SIGNALS: [&str; 8] = [
    "no matching package named",
    "couldn't resolve host",
    "could not resolve host",
    "spurious network error",
    "failed to download from",
    "failed to get ",
    "offline mode (via `--offline`)",
    "registry index was not found",
];

/// Lines that mean the failure IS the edited source. They outrank a
/// resolution signal: cargo prints a spurious network warning and then still
/// fails on `error[E…]`, and that failure must keep the fix header.
const SOURCE_SIGNALS: [&str; 3] = ["error[e", "could not compile", "error: test failed"];

fn classify_lint_failure(output: &str) -> LintFailure {
    let lowered = output.to_ascii_lowercase();
    if SOURCE_SIGNALS.iter().any(|signal| lowered.contains(signal)) {
        return LintFailure::Source;
    }
    if RESOLUTION_SIGNALS
        .iter()
        .any(|signal| lowered.contains(signal))
    {
        return LintFailure::NotVerified;
    }
    LintFailure::Source
}

/// The `: skipped (…)` reason for a resolution failure, phrased by whether this
/// run could have reached the registry at all: the same failure means two
/// different things under a no-network sandbox and under a networked run.
const LINT_NOT_VERIFIED_OFFLINE: &str =
    "dependency resolution unavailable — the registry index is \
     unreachable from this sandbox, so this says nothing about the edited source";
const LINT_NOT_VERIFIED_NETWORKED: &str =
    "dependency resolution failed with network access granted \
     — the registry, its credentials or the local cache is the problem, not the edited source";

struct LintPlan {
    /// Binary name, resolved against the sandboxed child PATH at execution
    /// time — a missing interpreter skips that file (best-effort).
    binary: &'static str,
    /// Display name for the `[Lint]` line.
    display: String,
    args: Vec<String>,
    timeout: Duration,
    workspace_access: WorkspaceAccess,
    /// Success output is progress noise, not a diagnostic (`cargo check`
    /// prints "Checking"/"Finished" to stderr even when it passes). e2e audit
    /// F-E2E-6: such plans report `: ok` on success regardless of output;
    /// plans without it (gofmt -l) treat non-empty success output as the
    /// finding itself and show it without the fix header.
    quiet_on_success: bool,
}

impl LintPlan {
    /// The command identity: two changed files whose plans share it need one
    /// lint run, not one each — a batch over one crate's files is one
    /// `cargo check` worth of work, however many files carry it.
    fn same_command(&self, other: &LintPlan) -> bool {
        self.binary == other.binary && self.args == other.args
    }
}

/// Choose the lint command for one changed file, or `None` to skip it
/// (unknown extension or deleted file). Interpreter availability is checked
/// at execution time, not here — this mapping is pure.
fn plan_for_path(workspace: &Path, relative_path: &str) -> Option<LintPlan> {
    let file = workspace.join(relative_path);
    if !file.is_file() {
        return None;
    }
    let extension = Path::new(relative_path).extension()?.to_str()?;
    match extension {
        "py" => Some(LintPlan {
            binary: "python3",
            // The `display` string is what the model reads when the check
            // fails, so it has to name the command that actually runs. An
            // earlier build printed `python3 -m py_compile <file>` while
            // executing `python3 -c <ast.parse …> <file>`, which sent the
            // reader chasing a command the linter never spawned (and, on a
            // machine where `py_compile`'s interpreter shim misbehaves, to a
            // failure the real command never produced).
            display: format!("python3 -c 'ast.parse' {relative_path}"),
            args: vec![
                "-c".to_string(),
                PY_AST_CHECK.to_string(),
                relative_path.to_string(),
            ],
            timeout: Duration::from_secs(LINT_TIMEOUT_SECS),
            workspace_access: WorkspaceAccess::ReadOnly,
            quiet_on_success: false,
        }),
        "js" | "mjs" | "cjs" => Some(LintPlan {
            binary: "node",
            display: format!("node --check {relative_path}"),
            args: vec!["--check".to_string(), relative_path.to_string()],
            timeout: Duration::from_secs(LINT_TIMEOUT_SECS),
            workspace_access: WorkspaceAccess::ReadOnly,
            quiet_on_success: false,
        }),
        "go" => Some(LintPlan {
            binary: "gofmt",
            display: format!("gofmt -l {relative_path}"),
            args: vec!["-l".to_string(), relative_path.to_string()],
            timeout: Duration::from_secs(LINT_TIMEOUT_SECS),
            workspace_access: WorkspaceAccess::ReadOnly,
            quiet_on_success: false,
        }),
        "rs" => {
            let manifest = nearest_cargo_manifest(workspace, relative_path)?;
            let manifest_rel = manifest
                .strip_prefix(workspace)
                .unwrap_or(&manifest)
                .to_string_lossy()
                .replace('\\', "/");
            Some(LintPlan {
                binary: "cargo",
                display: format!("cargo check --manifest-path {manifest_rel}"),
                args: vec![
                    "check".to_string(),
                    "--manifest-path".to_string(),
                    manifest_rel,
                ],
                timeout: Duration::from_secs(CARGO_CHECK_TIMEOUT_SECS),
                workspace_access: WorkspaceAccess::ReadWrite,
                quiet_on_success: true,
            })
        }
        _ => None,
    }
}

/// Plan the lint runs for a batch of changed files, deduped by command.
/// Files that share one Cargo manifest (an apply_patch batch over one crate)
/// share a single `cargo check` — running it per file spends N× the seconds
/// on one result. Order follows the first file that needed each plan.
fn plans_for_changed_files(workspace: &Path, changed_files: &[String]) -> Vec<LintPlan> {
    let mut plans: Vec<LintPlan> = Vec::new();
    for relative in changed_files {
        let Some(plan) = plan_for_path(workspace, relative) else {
            continue;
        };
        if plans.iter().any(|existing| existing.same_command(&plan)) {
            continue;
        }
        plans.push(plan);
    }
    plans
}

/// Walk up from the changed file's directory to the workspace root, stopping
/// at the first `Cargo.toml` — a scoped `cargo check` for the crate that
/// actually contains the edit instead of the whole workspace.
fn nearest_cargo_manifest(workspace: &Path, relative_path: &str) -> Option<PathBuf> {
    let mut dir = workspace.join(relative_path).parent()?.to_path_buf();
    loop {
        let candidate = dir.join("Cargo.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir == workspace || !dir.starts_with(workspace) {
            return None;
        }
        dir = dir.parent()?.to_path_buf();
    }
}

/// Keep the tail of a command's output (errors land at the end).
fn cap_output(output: &str) -> String {
    if output.len() <= LINT_OUTPUT_CHARS {
        return output.to_string();
    }
    // Slice at the nearest char boundary before the tail window so a
    // multibyte character is never split mid-sequence.
    let mut start = output.len() - LINT_OUTPUT_CHARS;
    while !output.is_char_boundary(start) {
        start += 1;
    }
    let mut text = output[start..].to_string();
    text.insert_str(0, "…[output truncated]\n");
    text
}

/// Whether this run's lint commands may reach the network: the session's
/// effective sandbox mode grants it. Auto-lint inherits the session grant
/// (e2e audit F-E2E-3): under the Full Access composition the model's own
/// `process_exec` fetched git dependencies fine while this check's scoped
/// `cargo check` re-attempted the same fetch DNS-dead in a no-network
/// sandbox on every patch. Plan mode keeps its read-only hold regardless of
/// the profile — its contract outranks the sandbox override for the
/// duration of the hold.
fn lint_allow_network(ctx: &ToolContext) -> bool {
    crate::builtin::session_grants_network(ctx)
}

/// Lint the given files after an edit and return the `[Lint]` section to
/// append to the patch tool's output (empty when disabled or nothing ran).
pub(super) async fn lint_changed_files(ctx: &ToolContext, changed_files: &[String]) -> String {
    if !ctx.config.agent.loop_config.auto_lint || changed_files.is_empty() {
        return String::new();
    }
    let allow_network = lint_allow_network(ctx);
    let plans = plans_for_changed_files(&ctx.workspace, changed_files);
    let extra_path_dirs = crate::builtin::configured_extra_path_dirs(ctx);

    let mut section = String::new();
    for plan in plans {
        if section.len() >= LINT_SECTION_CHARS {
            break;
        }
        let Some(command_path) = resolve_on_safe_path(&extra_path_dirs, plan.binary) else {
            continue;
        };
        let exec_ctx = ctx.clone();
        let workspace = ctx.workspace.clone();
        let guarded_options = GuardedExecOptions {
            workspace_access: plan.workspace_access,
            allow_network,
            extra_path_dirs: extra_path_dirs.clone(),
            ..GuardedExecOptions::default()
        };
        let args = plan.args.clone();
        let display = plan.display.clone();
        let quiet_on_success = plan.quiet_on_success;
        let timeout = plan.timeout;
        let result = spawn_blocking(move || {
            execute_guarded_command_timed(
                &exec_ctx,
                &command_path,
                &args,
                &workspace,
                guarded_options,
                timeout,
            )
        })
        .await;

        match result {
            Err(join_error) => {
                push_line(
                    &mut section,
                    &format!("[Lint] {display}: skipped (task join error: {join_error})"),
                );
            }
            Ok(Err(error)) => {
                push_line(
                    &mut section,
                    &format!("[Lint] {display}: skipped ({error})"),
                );
            }
            Ok(Ok(TimedCommandResult::TimedOut)) => {
                push_line(
                    &mut section,
                    &format!("[Lint] {display}: timed out after {}s", timeout.as_secs()),
                );
            }
            Ok(Ok(TimedCommandResult::Completed { success, output })) => {
                push_line(
                    &mut section,
                    &render_lint_result(
                        &display,
                        success,
                        &output,
                        quiet_on_success,
                        allow_network,
                    ),
                );
            }
        }
    }
    section
}

/// Render one lint command's `[Lint]` line(s). Success is the child's real
/// exit status, never output emptiness (e2e audit F-E2E-6: `cargo check`
/// prints verbose progress to stderr even when it passes, which the old
/// emptiness check reported as a failure to fix on every clean patch). A
/// plan with `quiet_on_success` (cargo) reports `: ok` regardless of
/// progress noise; otherwise non-empty success output is the diagnostic
/// itself (gofmt -l's unformatted-file list) and is shown without the fix
/// header.
fn render_lint_result(
    display: &str,
    success: bool,
    output: &str,
    quiet_on_success: bool,
    allow_network: bool,
) -> String {
    let trimmed = output.trim_end();
    if success {
        if trimmed.is_empty() || quiet_on_success {
            format!("[Lint] {display}: ok")
        } else {
            format!("[Lint] {display}\n{}", cap_output(trimmed))
        }
    } else if classify_lint_failure(trimmed) == LintFailure::NotVerified {
        let reason = if allow_network {
            LINT_NOT_VERIFIED_NETWORKED
        } else {
            LINT_NOT_VERIFIED_OFFLINE
        };
        format!("[Lint] {display}: skipped ({reason})")
    } else if trimmed.is_empty() {
        format!("[Lint] {display}\n{LINT_FIX_HEADER}")
    } else {
        format!(
            "[Lint] {display}\n{LINT_FIX_HEADER}\n{}",
            cap_output(trimmed)
        )
    }
}

fn push_line(section: &mut String, line: &str) {
    if !section.is_empty() {
        section.push('\n');
    }
    section.push_str(line);
}

#[cfg(test)]
mod tests {
    use super::super::tests::{test_ctx, test_ctx_with_config};
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn plans_python_syntax_check() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.py"), "x = 1\n").unwrap();
        let plan = plan_for_path(dir.path(), "a.py").unwrap();
        // The display must name the command that runs (`-c <ast.parse …>`),
        // not a `py_compile` the linter never spawns.
        assert_eq!(plan.display, "python3 -c 'ast.parse' a.py");
        assert_eq!(plan.args[0], "-c");
        assert_eq!(plan.args[2], "a.py");
        assert_eq!(plan.workspace_access, WorkspaceAccess::ReadOnly);
    }

    #[test]
    fn plans_node_check_for_js_variants() {
        let dir = tempdir().unwrap();
        for (name, extension) in [("a.js", "js"), ("b.mjs", "mjs"), ("c.cjs", "cjs")] {
            std::fs::write(dir.path().join(name), "console.log(1)\n").unwrap();
            let plan = plan_for_path(dir.path(), name).unwrap();
            assert_eq!(plan.display, format!("node --check {name}"), "{extension}");
            assert_eq!(plan.args, vec!["--check", name]);
        }
    }

    #[test]
    fn plans_gofmt_listing() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.go"), "package main\n").unwrap();
        let plan = plan_for_path(dir.path(), "a.go").unwrap();
        assert_eq!(plan.display, "gofmt -l a.go");
    }

    #[test]
    fn batch_plans_dedupe_to_one_run_per_command() {
        // An apply_patch batch over one crate shares a single `cargo check`;
        // running it per file spends N× the seconds on one result (the
        // corpus's honest edit latency is ~6.7 s median — all of it lint).
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("tool.py"), "x = 1\n").unwrap();

        let plans = plans_for_changed_files(
            dir.path(),
            &[
                "src/lib.rs".to_string(),
                "src/main.rs".to_string(),
                "tool.py".to_string(),
            ],
        );
        assert_eq!(
            plans.len(),
            2,
            "one cargo check for the crate, one py check"
        );
        assert_eq!(plans[0].binary, "cargo");
        assert_eq!(plans[1].binary, "python3");

        // A second manifest is a different command and keeps its own run.
        std::fs::create_dir_all(dir.path().join("other/src")).unwrap();
        std::fs::write(
            dir.path().join("other/Cargo.toml"),
            "[package]\nname = \"y\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("other/src/lib.rs"), "pub fn b() {}\n").unwrap();
        let plans = plans_for_changed_files(
            dir.path(),
            &["src/lib.rs".to_string(), "other/src/lib.rs".to_string()],
        );
        assert_eq!(plans.len(), 2, "different manifests are different commands");
    }

    #[test]
    fn lint_success_follows_exit_status_not_output_emptiness() {
        // e2e audit F-E2E-6: `cargo check` prints verbose progress to stderr
        // even when it passes. Success comes from the child's exit status;
        // quiet plans (cargo) collapse the noise to `: ok`, loud plans
        // (gofmt -l) keep non-empty success output as the diagnostic itself.
        let cargo_noise = "   Compiling serde v1.0.229\n\
                              Checking todo_cli v0.1.0\n\
                              Finished `dev` profile [unoptimized] target(s) in 5.18s\n";
        assert_eq!(
            render_lint_result(
                "cargo check --manifest-path Cargo.toml",
                true,
                cargo_noise,
                true,
                false
            ),
            "[Lint] cargo check --manifest-path Cargo.toml: ok",
            "cargo success with progress noise must read as ok"
        );
        assert_eq!(
            render_lint_result("node --check a.js", true, "", false, false),
            "[Lint] node --check a.js: ok",
        );
        let gofmt_finding = "a.go\n";
        let rendered = render_lint_result("gofmt -l a.go", true, gofmt_finding, false, false);
        assert!(
            rendered.starts_with("[Lint] gofmt -l a.go\na.go")
                && !rendered.contains(LINT_FIX_HEADER),
            "gofmt's file list is the diagnostic, not a failure: {rendered}"
        );
        let rendered = render_lint_result(
            "cargo check",
            false,
            "error[E0107]: generic args wrong\nExit code: 101",
            true,
            false,
        );
        assert!(
            rendered.contains(LINT_FIX_HEADER) && rendered.contains("error[E0107]"),
            "real failures keep the fix header and the output: {rendered}"
        );
        assert_eq!(
            render_lint_result("cargo check", false, "", true, false),
            format!("[Lint] cargo check\n{LINT_FIX_HEADER}"),
        );
    }

    #[test]
    fn a_registry_failure_reads_as_not_verified_not_as_a_compile_error() {
        // Live 2026-11-28, run 7900dd85: nine clean `render.rs` patches, then
        // every post-patch `cargo check` failed on an unreachable index under
        // the fix header. The child spent its remaining iterations on
        // `~/.cargo` archaeology chasing a code signal that was an
        // environment signal; the work it had already done went unverified.
        let offline = "    Updating crates.io index\n\
                       warning: spurious network error (3 tries remaining): [6] \
                       Couldn't resolve host name (Could not resolve host: index.crates.io)\n\
                       error: no matching package named `egui` found\n\
                       location searched: crates.io index\n\
                       required by package `pedal_shared v0.3.0`\n\
                       note: offline mode (via `--offline`) can sometimes cause surprising \
                       resolution failures\n\
                       Exit code: 101";
        assert_eq!(classify_lint_failure(offline), LintFailure::NotVerified);
        let rendered = render_lint_result(
            "cargo check --manifest-path crates/timemachine/Cargo.toml",
            false,
            offline,
            true,
            false,
        );
        assert!(
            rendered.contains(": skipped (dependency resolution unavailable"),
            "{rendered}"
        );
        assert!(
            rendered.contains("says nothing about the edited source"),
            "the line must not ask for a code fix: {rendered}"
        );
        assert!(
            !rendered.contains(LINT_FIX_HEADER),
            "an environment failure is never a fix-header diagnostic: {rendered}"
        );

        // The same output under a session that HAS network says something
        // different: the registry or its credentials are the problem.
        let networked = render_lint_result(
            "cargo check --manifest-path crates/timemachine/Cargo.toml",
            false,
            offline,
            true,
            true,
        );
        assert!(
            networked.contains("network access granted"),
            "a networked run must not claim it is offline: {networked}"
        );
        assert!(!networked.contains(LINT_FIX_HEADER), "{networked}");
    }

    #[test]
    fn a_compile_error_after_a_network_warning_still_keeps_the_fix_header() {
        // A real diagnostic outranks a resolution signal in the same output:
        // cargo can warn about the network and then fail on the edit.
        let mixed = "warning: spurious network error (3 tries remaining)\n\
                     error[E0308]: mismatched types\n\
                     error: could not compile `timemachine` (lib) due to 1 previous error\n\
                     Exit code: 101";
        assert_eq!(classify_lint_failure(mixed), LintFailure::Source);
        let rendered = render_lint_result("cargo check", false, mixed, true, false);
        assert!(
            rendered.contains(LINT_FIX_HEADER) && rendered.contains("error[E0308]"),
            "{rendered}"
        );
    }

    #[test]
    fn lint_network_follows_the_session_sandbox_grant() {
        // e2e audit F-E2E-3: the lint exec must inherit the session's
        // network grant, not always exec dry — a full-access session's
        // scoped `cargo check` fetched git deps fine while auto-lint died
        // on DNS for the same fetch.
        let dir = tempdir().unwrap();
        let mut ctx = test_ctx(dir.path().to_path_buf());
        assert!(!lint_allow_network(&ctx), "default config grants nothing");
        ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
        assert!(lint_allow_network(&ctx), "full-access session inherits");
        ctx.plan_mode = true;
        assert!(
            !lint_allow_network(&ctx),
            "plan mode outranks the sandbox override"
        );
        ctx.sandbox_mode_override = None;
        assert!(
            !lint_allow_network(&ctx),
            "plan mode without the override stays dry"
        );
    }

    #[test]
    fn plans_scoped_cargo_check() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("crates/foo/src")).unwrap();
        std::fs::write(
            dir.path().join("crates/foo/Cargo.toml"),
            "[package]\nname = \"foo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("crates/foo/src/lib.rs"), "pub fn f() {}\n").unwrap();
        let plan = plan_for_path(dir.path(), "crates/foo/src/lib.rs").unwrap();
        assert_eq!(
            plan.display,
            "cargo check --manifest-path crates/foo/Cargo.toml"
        );
        assert_eq!(plan.args[1], "--manifest-path");
        assert_eq!(plan.args[2], "crates/foo/Cargo.toml");
        assert_eq!(plan.workspace_access, WorkspaceAccess::ReadWrite);
    }

    #[test]
    fn skips_unknown_extensions_and_missing_files() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.ts"), "const x: number = 1;\n").unwrap();
        assert!(plan_for_path(dir.path(), "a.ts").is_none());
        assert!(plan_for_path(dir.path(), "gone.py").is_none());
    }

    #[test]
    fn nearest_manifest_walks_up_to_workspace_root() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        std::fs::create_dir_all(dir.path().join("src/nested/deep")).unwrap();
        std::fs::write(dir.path().join("src/nested/deep/lib.rs"), "pub fn f() {}\n").unwrap();
        assert_eq!(
            nearest_cargo_manifest(dir.path(), "src/nested/deep/lib.rs"),
            Some(dir.path().join("Cargo.toml"))
        );
    }

    #[test]
    fn cap_output_keeps_the_tail() {
        let long = "x".repeat(LINT_OUTPUT_CHARS + 500);
        let capped = cap_output(&long);
        assert!(capped.starts_with("…[output truncated]\n"));
        assert_eq!(
            capped.len(),
            "…[output truncated]\n".len() + LINT_OUTPUT_CHARS
        );
        let short = "error: syntax".to_string();
        assert_eq!(cap_output(&short), short);
    }

    #[tokio::test]
    async fn lint_disabled_returns_empty() {
        let dir = tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.loop_config.auto_lint = false;
        let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
        let section = lint_changed_files(&ctx, &["a.py".to_string()]).await;
        assert!(section.is_empty());
    }

    #[tokio::test]
    async fn empty_changed_files_returns_empty() {
        let dir = tempdir().unwrap();
        let ctx = test_ctx(dir.path().to_path_buf());
        let section = lint_changed_files(&ctx, &[]).await;
        assert!(section.is_empty());
    }

    /// Live check: a broken Python file produces the fix header,
    /// a clean one produces `ok`. Skipped when `python3` is not on the
    /// sandboxed child PATH (e.g. CI images without Python). The lint engine
    /// executes through the platform sandbox rung (Seatbelt on macOS,
    /// bubblewrap/Landlock on Linux) and the policy-gated host path on
    /// Windows, so the full assertion runs on all three; see the
    /// sandbox-unavailable variant for the graceful skip contract.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[tokio::test]
    async fn lints_python_files_when_python_is_available() {
        #[cfg(target_os = "linux")]
        if !super::super::bwrap_available() && !super::super::landlock::landlock_available() {
            eprintln!("skipping: no Linux sandbox rung (bubblewrap/Landlock) on this machine");
            return;
        }
        // Resolution is pinned to the system interpreter so the assertion runs
        // wherever one exists; see `sandbox_interpreter_path_dirs` for the host
        // fact that made this test fail for weeks on a machine whose `python3`
        // is uv's home-directory symlink chain.
        let extra_path_dirs = crate::builtin::tests::sandbox_interpreter_path_dirs();
        if extra_path_dirs.is_empty() || resolve_on_safe_path(&[], "python3").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let workspace = dir.path();
        std::fs::write(workspace.join("good.py"), "x = 1\n").unwrap();
        std::fs::write(workspace.join("bad.py"), "def broken(:\n").unwrap();
        let mut config = config::Config::default();
        config.security.extra_child_path_dirs = extra_path_dirs;
        let ctx = crate::builtin::tests::test_ctx_with_config(workspace.to_path_buf(), config);
        let section =
            lint_changed_files(&ctx, &["good.py".to_string(), "bad.py".to_string()]).await;
        assert!(
            section.contains("python3 -c 'ast.parse' good.py: ok"),
            "{section}"
        );
        assert!(
            section.contains("python3 -c 'ast.parse' bad.py"),
            "{section}"
        );
        assert!(section.contains(LINT_FIX_HEADER), "{section}");
        assert!(section.contains("SyntaxError"), "{section}");
    }

    /// The best-effort contract where the guarded exec genuinely can't run —
    /// Linux without bubblewrap on a pre-5.13 kernel, or an exotic OS: a
    /// missing sandbox must produce an explicit `skipped` note per file —
    /// never a hard failure. (The lint engine is deliberately non-fatal for
    /// the agent; this pins that the note text survives.)
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[tokio::test]
    async fn lint_skips_gracefully_when_sandbox_unavailable() {
        #[cfg(target_os = "linux")]
        if super::super::bwrap_available() || super::super::landlock::landlock_available() {
            eprintln!("skipping: a Linux sandbox rung is available, so lint runs for real");
            return;
        }
        let dir = tempdir().unwrap();
        let workspace = dir.path();
        std::fs::write(workspace.join("good.py"), "x = 1\n").unwrap();
        let ctx = test_ctx(workspace.to_path_buf());
        let section = lint_changed_files(&ctx, &["good.py".to_string()]).await;
        assert!(
            section.contains("python3 -m py_compile good.py: skipped"),
            "{section}"
        );
        assert!(
            !section.contains(LINT_FIX_HEADER),
            "a skipped lint must not claim a fix is needed: {section}"
        );
    }
}
