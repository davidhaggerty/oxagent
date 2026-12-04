//! Typed command and network authorization shared by operators and benchmarks.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_COMMAND_TIMEOUT_SECONDS: u64 = 600;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandWorkspaceAccess {
    #[default]
    None,
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRule {
    pub executable: String,
    #[serde(default)]
    pub args_prefix: Vec<String>,
    /// Explicit executable-level options accepted before `args_prefix`.
    /// This is useful for tools such as Cargo whose documented global flags
    /// may precede `test`, `check`, or `fmt`.
    #[serde(default)]
    pub leading_args: Vec<String>,
    #[serde(default)]
    pub workspace_access: CommandWorkspaceAccess,
    #[serde(default)]
    pub network: bool,
    pub timeout_seconds: u64,
}

impl CommandRule {
    pub fn new(
        executable: impl Into<String>,
        args_prefix: impl IntoIterator<Item = impl Into<String>>,
        workspace_access: CommandWorkspaceAccess,
        timeout_seconds: u64,
    ) -> Self {
        Self {
            executable: executable.into(),
            args_prefix: args_prefix.into_iter().map(Into::into).collect(),
            leading_args: Vec::new(),
            workspace_access,
            network: false,
            timeout_seconds,
        }
    }

    /// Allow a small, explicit set of options before the subcommand prefix.
    pub fn with_leading_args(
        mut self,
        leading_args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.leading_args = leading_args.into_iter().map(Into::into).collect();
        self
    }

    fn validate(&self) -> Result<()> {
        let executable = self.executable.as_str();
        if executable.is_empty()
            || executable == "."
            || executable == ".."
            || executable.contains(['/', '\\', '\0'])
            || executable.chars().any(char::is_whitespace)
        {
            return Err(Error::Config(format!(
                "command policy executable '{executable}' must be a plain executable name"
            )));
        }
        if self
            .args_prefix
            .iter()
            .chain(&self.leading_args)
            .any(|arg| arg.contains('\0'))
        {
            return Err(Error::Config(format!(
                "command policy for '{executable}' contains a null byte"
            )));
        }
        if !(1..=MAX_COMMAND_TIMEOUT_SECONDS).contains(&self.timeout_seconds) {
            return Err(Error::Config(format!(
                "command policy timeout for '{executable}' must be between 1 and {MAX_COMMAND_TIMEOUT_SECONDS} seconds"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandPolicy(pub Vec<CommandRule>);

impl CommandPolicy {
    pub fn validate(&self) -> Result<()> {
        let mut identities = HashSet::new();
        for rule in &self.0 {
            rule.validate()?;
            if !identities.insert((&rule.executable, &rule.args_prefix, &rule.leading_args)) {
                return Err(Error::Config(format!(
                    "duplicate command policy rule for '{}' with args prefix {:?}",
                    rule.executable, rule.args_prefix
                )));
            }
        }
        Ok(())
    }

    /// Selects the most specific declared rule. An exact executable match is
    /// required and the requested argv must start with the declared prefix.
    pub fn matching_rule(&self, executable: &str, args: &[String]) -> Option<&CommandRule> {
        self.0
            .iter()
            .filter(|rule| rule.executable == executable && rule.matches_args(args))
            .max_by_key(|rule| rule.args_prefix.len())
    }
}

impl CommandRule {
    fn matches_args(&self, args: &[String]) -> bool {
        let mut prefix_start = 0;
        while prefix_start < args.len()
            && self
                .leading_args
                .iter()
                .any(|allowed| allowed == &args[prefix_start])
        {
            prefix_start += 1;
        }
        args[prefix_start..].starts_with(self.args_prefix.as_slice())
    }
}

/// How many nested `env` trampolines to unwrap before giving up. Real
/// invocations nest zero or one deep; the bound exists so a hostile argv
/// cannot spin the resolver.
const MAX_ENV_DEPTH: usize = 4;

/// The executable and arguments an `env` trampoline actually runs.
///
/// `env [OPTION]… [NAME=VALUE]… COMMAND [ARG]…` is transparent — the child
/// sees the argv that follows the assignment list — but the policy matches on
/// the executable name, so an `env`-wrapped call matches no rule at all. It
/// then falls to the unknown-command path: a maximally permissive float under
/// a human-in-the-loop policy (read-write workspace plus network, for what may
/// be a read-only inspection), and a hard denial under `unattended`, where no
/// operator is watching to allow it. Judge the command that will actually run.
///
/// Returns the input unchanged when there is no trampoline to resolve: the
/// command is not `env`, no command follows the assignments, or the invocation
/// hides the command in a `--split-string` payload that needs its own grammar.
/// That last case is deliberate — an unresolvable shape keeps the unmatched
/// disposition, which is the safe one.
pub fn resolve_env_invocation<'a>(command: &'a str, args: &'a [String]) -> (&'a str, &'a [String]) {
    let mut command = command;
    let mut args = args;
    for _ in 0..MAX_ENV_DEPTH {
        if command != "env" {
            break;
        }
        match strip_env_trampoline(args) {
            Some((inner_command, inner_args)) => {
                command = inner_command;
                args = inner_args;
            }
            None => break,
        }
    }
    (command, args)
}

/// One level of [`resolve_env_invocation`]: skip `env`'s options and
/// assignments, then split the remainder into the command and its arguments.
fn strip_env_trampoline(args: &[String]) -> Option<(&str, &[String])> {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            index += 1;
            break;
        }
        // `-` is not an `env` option; it is the command.
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        // `--split-string` carries the command inside a string that needs its
        // own quoting and expansion rules. Refusing to guess is the point.
        if arg == "-S" || arg.starts_with("--split-string") {
            return None;
        }
        // Options that consume the following argument, in both spellings.
        if matches!(arg.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
            index += 2;
            continue;
        }
        // A clustered short option (`-iuNAME`, `-iC dir`) takes a value when
        // its last letter is one of the value-bearing ones.
        let short_cluster_takes_value = !arg.starts_with("--")
            && arg.len() > 1
            && arg
                .chars()
                .last()
                .is_some_and(|last| last == 'u' || last == 'C');
        index += if short_cluster_takes_value { 2 } else { 1 };
    }
    while args.get(index).is_some_and(|arg| is_env_assignment(arg)) {
        index += 1;
    }
    let command = args.get(index)?;
    Some((command.as_str(), &args[index + 1..]))
}

/// `NAME=VALUE`, where `NAME` is a POSIX environment variable name. The
/// leading-letter rule is what separates an assignment from a command that
/// merely contains `=` in its path or arguments.
fn is_env_assignment(arg: &str) -> bool {
    let Some((name, _)) = arg.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|rest| rest.is_ascii_alphanumeric() || rest == '_')
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicy {
    #[serde(default)]
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(executable: &str, args_prefix: &[&str]) -> CommandRule {
        CommandRule::new(
            executable,
            args_prefix.iter().copied(),
            CommandWorkspaceAccess::ReadOnly,
            120,
        )
    }

    #[test]
    fn command_policy_requires_exact_executable_and_prefix() {
        let policy = CommandPolicy(vec![rule("cargo", &["check"])]);
        assert!(policy
            .matching_rule("cargo", &["check".to_string(), "--workspace".to_string()])
            .is_some());
        assert!(policy
            .matching_rule("cargo", &["test".to_string()])
            .is_none());
        assert!(policy
            .matching_rule("cargo-nextest", &["check".to_string()])
            .is_none());
    }

    #[test]
    fn command_policy_uses_most_specific_prefix() {
        let broad = rule("git", &["diff"]);
        let specific = CommandRule {
            workspace_access: CommandWorkspaceAccess::ReadWrite,
            ..rule("git", &["diff", "--cached"])
        };
        let policy = CommandPolicy(vec![broad, specific]);
        let matched = policy
            .matching_rule("git", &["diff".to_string(), "--cached".to_string()])
            .unwrap();
        assert_eq!(matched.workspace_access, CommandWorkspaceAccess::ReadWrite);
    }

    #[test]
    fn command_policy_accepts_explicit_leading_options() {
        let policy = CommandPolicy(vec![
            rule("cargo", &["test"]).with_leading_args(["--offline", "--frozen"])
        ]);
        assert!(policy
            .matching_rule(
                "cargo",
                &[
                    "--offline".to_string(),
                    "test".to_string(),
                    "--lib".to_string()
                ]
            )
            .is_some());
        assert!(policy
            .matching_rule(
                "cargo",
                &[
                    "--offline".to_string(),
                    "--frozen".to_string(),
                    "test".to_string()
                ]
            )
            .is_some());
        assert!(policy
            .matching_rule("cargo", &["--color=always".to_string(), "test".to_string()])
            .is_none());
    }

    #[test]
    fn command_policy_rejects_duplicate_and_invalid_rules() {
        assert!(
            CommandPolicy(vec![rule("cargo", &["test"]), rule("cargo", &["test"])])
                .validate()
                .is_err()
        );
        assert!(CommandPolicy(vec![rule("../cargo", &["test"])])
            .validate()
            .is_err());
        let mut invalid_timeout = rule("cargo", &["test"]);
        invalid_timeout.timeout_seconds = 0;
        assert!(CommandPolicy(vec![invalid_timeout]).validate().is_err());
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn resolve_env_invocation_unwraps_assignments_and_options() {
        // The shape a model reaches for when it needs a machine fact the
        // harness does not provide: the assignments must not hide the command.
        let args = argv(&[
            "DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer",
            "HOME=/Users/dev",
            "/usr/bin/xcrun",
            "simctl",
            "list",
            "devices",
        ]);
        let (command, rest) = resolve_env_invocation("env", &args);
        assert_eq!(command, "/usr/bin/xcrun");
        assert_eq!(rest, ["simctl", "list", "devices"]);

        // Boolean, value-bearing, and clustered short options.
        let args = argv(&["-i", "-u", "PATH", "-C", "/tmp", "cargo", "test"]);
        let (command, rest) = resolve_env_invocation("env", &args);
        assert_eq!(command, "cargo");
        assert_eq!(rest, ["test"]);
        let args = argv(&["-iuPATH", "cargo", "test"]);
        let (command, rest) = resolve_env_invocation("env", &args);
        assert_eq!(command, "cargo");
        assert_eq!(rest, ["test"]);

        // `--` ends option parsing, so a command that looks like an option
        // survives as the command.
        let args = argv(&["-i", "--", "-weird", "arg"]);
        let (command, rest) = resolve_env_invocation("env", &args);
        assert_eq!(command, "-weird");
        assert_eq!(rest, ["arg"]);

        // Nested trampolines resolve to the innermost command.
        let args = argv(&["A=1", "env", "B=2", "git", "status"]);
        let (command, rest) = resolve_env_invocation("env", &args);
        assert_eq!(command, "git");
        assert_eq!(rest, ["status"]);
    }

    #[test]
    fn resolve_env_invocation_leaves_unresolvable_shapes_alone() {
        // Not a trampoline: unchanged, so the caller's normal rule match runs.
        let args = argv(&["status"]);
        assert_eq!(resolve_env_invocation("git", &args), ("git", &args[..]));

        // A command that merely contains `=` is not an assignment, so it is
        // still the command.
        let args = argv(&["--config=release", "build"]);
        assert_eq!(resolve_env_invocation("cargo", &args), ("cargo", &args[..]));

        // A bare `env` with nothing after the assignments has no command to
        // judge, so the original (unmatched) shape stands.
        let args = argv(&["A=1", "B=2"]);
        assert_eq!(resolve_env_invocation("env", &args), ("env", &args[..]));
        assert_eq!(resolve_env_invocation("env", &[]), ("env", &[][..]));

        // `--split-string` hides the command in a payload with its own
        // quoting grammar; guessing at it would be worse than not matching.
        let args = argv(&["-S", "sh -c 'echo hi'"]);
        assert_eq!(resolve_env_invocation("env", &args), ("env", &args[..]));
        let args = argv(&["--split-string=git status"]);
        assert_eq!(resolve_env_invocation("env", &args), ("env", &args[..]));
    }
}
