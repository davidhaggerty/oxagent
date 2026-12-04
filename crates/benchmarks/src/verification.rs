//! Safe post-run verification command parsing and execution.
//!
//! Extracted from the `shared` types crate so the leaf stays data-only. The
//! sole consumer is [`crate::runner`], which runs each task's
//! `verification_commands` against an isolated workspace and scores the
//! resulting [`shared::VerificationResult`]s.

use chrono::Utc;
use shared::error::{Error, Result};
use shared::VerificationResult;

/// Programs permitted in verification commands. These are common build/test
/// runners that operate on the workspace without shell metacharacters.
pub const VERIFICATION_ALLOWED_COMMANDS: &[&str] = &[
    "cargo", "uv", "npm", "pnpm", "yarn", "bun", "make", "just", "swift",
];

/// Run a set of verification commands in the given workspace, skipping blank
/// entries. Each command runs independently; a failure in one does not stop
/// the others. Every command is bounded by `timeout` — a hung build/test
/// runner is killed rather than wedging the benchmark worker forever.
pub(crate) fn run_verification_commands(
    workspace_path: &str,
    commands: &[String],
    timeout: std::time::Duration,
) -> Vec<VerificationResult> {
    commands
        .iter()
        .filter_map(|command| {
            let command = command.trim();
            (!command.is_empty())
                .then(|| run_verification_command(workspace_path, command, timeout))
        })
        .collect()
}

/// Run a single verification command safely in the given workspace.
///
/// The child is spawned and polled; if it does not exit within `timeout` the
/// process is killed and the result records a timeout failure. This mirrors
/// the bounded-exec guarantee chat-mode `process_exec` gives its tool calls —
/// verification must never block the worker without a deadline.
pub fn run_verification_command(
    workspace_path: &str,
    command: &str,
    timeout: std::time::Duration,
) -> VerificationResult {
    let started = Utc::now();
    let (program, args) = match parse_verification_command(command) {
        Ok(parsed) => parsed,
        Err(error) => {
            return VerificationResult {
                command: command.to_string(),
                success: false,
                exit_code: None,
                output: error.to_string(),
                executed_at: started,
            };
        }
    };

    let output = match run_verification_child(workspace_path, &program, &args, timeout) {
        Ok(Some(output)) => output,
        // The child was killed at the deadline — a timed-out verification,
        // not a harness failure.
        Ok(None) => {
            return VerificationResult {
                command: command.to_string(),
                success: false,
                exit_code: None,
                output: format!(
                    "verification command timed out after {}s",
                    timeout.as_secs()
                ),
                executed_at: started,
            };
        }
        Err(error) => {
            return VerificationResult {
                command: command.to_string(),
                success: false,
                exit_code: None,
                output: format!("failed to run verification command: {}", error),
                executed_at: started,
            };
        }
    };
    let mut rendered = String::new();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !stdout.is_empty() {
        rendered.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !rendered.is_empty() {
            rendered.push('\n');
        }
        rendered.push_str(&stderr);
    }
    if rendered.chars().count() > 8_000 {
        rendered = rendered.chars().take(8_000).collect();
    }

    VerificationResult {
        command: command.to_string(),
        success: output.status.success(),
        exit_code: output.status.code(),
        output: rendered,
        executed_at: started,
    }
}

/// Spawn the verification child and wait for it with a hard deadline. On
/// timeout the child is killed (best-effort) so a hung `cargo test` cannot
/// leak or wedge the worker. Returns the child's captured output, or `None`
/// when the deadline expired and the child was killed.
fn run_verification_child(
    workspace_path: &str,
    program: &str,
    args: &[String],
    timeout: std::time::Duration,
) -> std::io::Result<Option<std::process::Output>> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .current_dir(workspace_path)
        .env("OXAGENT_VERIFICATION", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => return child.wait_with_output().map(Some),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    // Deadline hit — kill the child before reporting timeout.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(None);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    }
}

/// Parse a verification command into (program, args), validating that the
/// program is allowlisted and arguments contain no shell metacharacters.
pub fn parse_verification_command(command: &str) -> Result<(String, Vec<String>)> {
    let parts = split_verification_command(command)?;
    let Some((program, args)) = parts.split_first() else {
        return Err(Error::Gateway(
            "verification command cannot be empty".to_string(),
        ));
    };
    validate_verification_program(program)?;
    for arg in args {
        validate_verification_arg(arg)?;
    }
    Ok((program.clone(), args.to_vec()))
}

/// Split a command string into whitespace-delimited parts, respecting single
/// and double quotes.
pub fn split_verification_command(command: &str) -> Result<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in command.chars() {
        match (quote, ch) {
            (None, '\'' | '"') => quote = Some(ch),
            (Some(q), ch) if ch == q => quote = None,
            (None, ch) if ch.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err(Error::Gateway(
            "verification command contains an unterminated quote".to_string(),
        ));
    }
    if !current.is_empty() {
        parts.push(current);
    }
    Ok(parts)
}

/// Validate that the program name is a plain, allowlisted command.
pub fn validate_verification_program(program: &str) -> Result<()> {
    if program.contains('/') || program.contains('\\') || program.contains('.') {
        return Err(Error::Gateway(format!(
            "verification command '{}' must be a plain command name",
            program
        )));
    }
    if !VERIFICATION_ALLOWED_COMMANDS.contains(&program) {
        return Err(Error::Gateway(format!(
            "verification command '{}' is not allowed. Allowed: {}",
            program,
            VERIFICATION_ALLOWED_COMMANDS.join(", ")
        )));
    }
    Ok(())
}

/// Validate a single argument: reject absolute paths, traversal, and shell
/// metacharacters.
pub fn validate_verification_arg(arg: &str) -> Result<()> {
    const BLOCKED: &[&str] = &[
        ";", "|", "&&", "||", "`", "$(", "${", ">", ">>", "<", "<<", "\0", "\n", "\r", "../",
        "..\\",
    ];
    if arg.starts_with('/') || arg.starts_with('~') {
        return Err(Error::Gateway(format!(
            "verification argument '{}' must stay workspace-relative",
            arg
        )));
    }
    if let Some(pattern) = BLOCKED.iter().find(|pattern| arg.contains(**pattern)) {
        return Err(Error::Gateway(format!(
            "verification argument '{}' contains blocked pattern '{}'",
            arg, pattern
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deadline these paths never reach: the blank entry is skipped and
    /// the blocked command is rejected before a child is spawned.
    const UNREACHED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

    #[test]
    fn parse_verification_command_accepts_simple_repo_checks() {
        let (program, args) = parse_verification_command("cargo test --workspace").unwrap();
        assert_eq!(program, "cargo");
        assert_eq!(args, vec!["test", "--workspace"]);
    }

    #[test]
    fn parse_verification_command_blocks_shell_operators() {
        let error = parse_verification_command("cargo test --workspace && rm -rf /").unwrap_err();
        assert!(error.to_string().contains("contains blocked pattern '&&'"));
    }

    #[test]
    fn parse_verification_command_blocks_unapproved_programs() {
        let error = parse_verification_command("curl https://example.com").unwrap_err();
        assert!(error.to_string().contains("is not allowed"));
    }

    #[test]
    fn run_verification_commands_skips_empty_entries() {
        let results = run_verification_commands(
            "/tmp",
            &[String::new(), "   ".to_string()],
            UNREACHED_TIMEOUT,
        );
        assert!(results.is_empty());
    }

    #[test]
    fn run_verification_command_captures_parse_error() {
        let result = run_verification_command("/tmp", "rm -rf /", UNREACHED_TIMEOUT);
        assert!(!result.success);
        assert!(result.output.contains("is not allowed"));
    }

    #[cfg(unix)]
    #[test]
    fn run_verification_child_kills_a_hung_child_at_the_deadline() {
        // A verification child that never exits must be killed at the timeout
        // rather than blocking the worker forever. `sleep` is guaranteed on
        // unix; the allowlist check happens one layer up in
        // `run_verification_command`, so calling the child spawner directly
        // is the deterministic probe.
        let started = std::time::Instant::now();
        let output = run_verification_child(
            "/tmp",
            "sleep",
            &["30".to_string()],
            std::time::Duration::from_millis(300),
        )
        .expect("child spawn should succeed");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "verification must not hang past the deadline (took {elapsed:?})"
        );
        assert!(
            output.is_none(),
            "a killed child must report None (timed out), got: {output:?}"
        );
    }
}
