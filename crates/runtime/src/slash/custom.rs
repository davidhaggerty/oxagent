//! Custom operator commands: markdown prompt files under the
//! session workspace's `.agents/commands/` directory. A file named
//! `<name>.md` defines the `/name` command — YAML frontmatter (`description`,
//! `argument-hint`; unknown keys ignored) and a body that is the prompt the
//! command forwards to the agent loop, with `$ARGUMENTS` replaced by the
//! text after the command word. Built-in commands always win: a file can
//! never shadow `/goal`, `/help`, or any other catalog entry.

use std::path::PathBuf;

use shared::error::Result;

use crate::facade::OxAgentRuntime;

/// Upper bound on one command file — a prompt, not a novel.
pub const MAX_COMMAND_FILE_CHARS: usize = 100_000;

/// Upper bound on discovered commands, so a bloated directory cannot turn an
/// unknown-command reply into an unbounded listing.
pub const MAX_COMMANDS: usize = 64;

/// A parsed custom-command file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCommand {
    /// The command name, without the leading slash.
    pub name: String,
    /// The frontmatter `description`, when present.
    pub description: Option<String>,
    /// The frontmatter `argument-hint`, when present.
    pub argument_hint: Option<String>,
    /// The prompt body (frontmatter stripped).
    pub body: String,
}

/// Is `name` (no leading slash) a well-formed custom-command name? The
/// character set doubles as path-safety: no separators, no traversal, no
/// dotfiles.
fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The commands directory for the session's workspace. `None` when the
/// session has no project root (the command surface degrades gracefully —
/// unknown-command reply as usual).
async fn commands_dir(runtime: &OxAgentRuntime, session_id: &str) -> Result<Option<PathBuf>> {
    match crate::checkpoints::session_workspace(runtime, session_id).await {
        Ok(workspace) => Ok(Some(workspace.join(".agents").join("commands"))),
        Err(_) => Ok(None),
    }
}

/// Look up the custom command `/name`. `Ok(None)` when the session has no
/// workspace, the name is malformed, or no file defines it.
pub async fn lookup(
    runtime: &OxAgentRuntime,
    session_id: &str,
    name: &str,
) -> Result<Option<CustomCommand>> {
    if !valid_name(name) {
        return Ok(None);
    }
    let Some(dir) = commands_dir(runtime, session_id).await? else {
        return Ok(None);
    };
    let path = dir.join(format!("{name}.md"));
    let contents = match tokio::fs::read_to_string(&path).await {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(shared::error::Error::Io(error.to_string()));
        }
    };
    if contents.len() > MAX_COMMAND_FILE_CHARS {
        return Err(shared::error::Error::Agent(format!(
            "custom command `{name}` exceeds the {MAX_COMMAND_FILE_CHARS}-character file cap"
        )));
    }
    let (frontmatter, body) = split_frontmatter(&contents);
    Ok(Some(CustomCommand {
        name: name.to_string(),
        description: frontmatter_value(&frontmatter, "description"),
        argument_hint: frontmatter_value(&frontmatter, "argument-hint"),
        body: body.trim().to_string(),
    }))
}

/// Names of every custom command defined in the session workspace, sorted —
/// the "did you mean" half of an unknown-command reply.
pub async fn available(runtime: &OxAgentRuntime, session_id: &str) -> Result<Vec<String>> {
    let Some(dir) = commands_dir(runtime, session_id).await? else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    let mut entries = match tokio::fs::read_dir(&dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(names),
        Err(error) => return Err(shared::error::Error::Io(error.to_string())),
    };
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("md") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if valid_name(stem) {
                    names.push(stem.to_string());
                }
            }
        }
        if names.len() >= MAX_COMMANDS {
            break;
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// Expand a command body into the forwarded agent message: `$ARGUMENTS`
/// becomes the post-command text; with no placeholder and a non-empty arg
/// text, the args append as the operator's instruction below the prompt.
pub fn expand(command: &CustomCommand, args: &str) -> String {
    let args = args.trim();
    if command.body.contains("$ARGUMENTS") {
        command.body.replace("$ARGUMENTS", args)
    } else if args.is_empty() {
        command.body.clone()
    } else {
        format!("{}\n\n{}", command.body, args)
    }
}

/// Resolve a non-builtin command word (`/name`) against the custom-command
/// surface. `Some(message)` = a custom command matched — the caller forwards
/// the expanded message to the agent loop. `None` = no custom command by
/// this name (the caller replies with the unknown-command text).
pub async fn resolve(
    runtime: &OxAgentRuntime,
    session_id: &str,
    command_word: &str,
    args: &str,
) -> Result<Option<String>> {
    let Some(name) = command_word.strip_prefix('/') else {
        return Ok(None);
    };
    match lookup(runtime, session_id, name).await? {
        Some(command) => Ok(Some(expand(&command, args))),
        None => Ok(None),
    }
}

/// The unknown-command reply, plus the workspace's custom commands when any
/// exist — an operator who typed `/revew` should be able to see `/review`
/// was there for them.
pub(crate) async fn unknown_command_message(
    runtime: &OxAgentRuntime,
    session_id: &str,
    command_word: &str,
) -> String {
    let mut text =
        format!("Unknown command `{command_word}`. Type `/help` to list the available commands.");
    let names = available(runtime, session_id).await.unwrap_or_default();
    if !names.is_empty() {
        text.push_str(&format!(
            "\nCustom commands in this workspace: {}.",
            names.join(", ")
        ));
    }
    text
}

/// Minimal frontmatter split for command files: frontmatter is OPTIONAL
/// here (a bare prompt body is a valid command), so the rule is "a leading
/// `---` line opens it, the next `---` line closes it", anything else is
/// all body.
fn split_frontmatter(contents: &str) -> (String, String) {
    let mut lines = contents.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return (String::new(), contents.to_string());
    }
    let mut frontmatter = String::new();
    let mut consumed = contents.len();
    let mut offset = contents
        .find('\n')
        .map_or(contents.len(), |index| index + 1);
    for line in lines {
        if line.trim_end() == "---" {
            consumed = offset + line.len();
            break;
        }
        frontmatter.push_str(line);
        offset += line.len();
    }
    if consumed == contents.len() && !contents.ends_with("---") {
        // Unterminated frontmatter: treat the whole file as the body.
        return (String::new(), contents.to_string());
    }
    (frontmatter, contents[consumed..].to_string())
}

/// The value of a single-line `key: value` frontmatter entry (no nested
/// structures — command frontmatter is two flat strings).
fn frontmatter_value(frontmatter: &str, key: &str) -> Option<String> {
    frontmatter.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim() != key {
            return None;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .or_else(|| {
                value
                    .strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''))
            })
            .unwrap_or(value);
        Some(unquoted.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(body: &str) -> CustomCommand {
        CustomCommand {
            name: "review".to_string(),
            description: None,
            argument_hint: None,
            body: body.to_string(),
        }
    }

    #[test]
    fn valid_name_rejects_traversal_and_bad_shapes() {
        assert!(valid_name("review-pr"));
        assert!(valid_name("r2"));
        assert!(!valid_name(""));
        assert!(!valid_name("Review"));
        assert!(!valid_name("../etc"));
        assert!(!valid_name("a/b"));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name("-lead"));
        assert!(!valid_name(&"a".repeat(65)));
    }

    #[test]
    fn expand_substitutes_arguments_placeholder() {
        let cmd = command("Review $ARGUMENTS against the house style.");
        assert_eq!(
            expand(&cmd, "the parser module"),
            "Review the parser module against the house style."
        );
        // Empty args leave the placeholder consumed, not dangling.
        assert_eq!(expand(&cmd, ""), "Review  against the house style.");
    }

    #[test]
    fn expand_appends_args_when_no_placeholder() {
        let cmd = command("Summarize the changed files.");
        assert_eq!(
            expand(&cmd, "focus on tests"),
            "Summarize the changed files.\n\nfocus on tests"
        );
        assert_eq!(expand(&cmd, "  "), "Summarize the changed files.");
    }

    #[test]
    fn split_frontmatter_is_optional() {
        let (frontmatter, body) = split_frontmatter("Just a prompt body.");
        assert!(frontmatter.is_empty());
        assert_eq!(body, "Just a prompt body.");
    }

    #[test]
    fn split_frontmatter_reads_description_and_hint() {
        let (frontmatter, body) = split_frontmatter(
            "---\ndescription: Review a pull request\nargument-hint: \"[pr]\"\nignored: yes\n---\nBody here.\n",
        );
        assert_eq!(
            frontmatter_value(&frontmatter, "description").as_deref(),
            Some("Review a pull request")
        );
        assert_eq!(
            frontmatter_value(&frontmatter, "argument-hint").as_deref(),
            Some("[pr]")
        );
        // Unknown keys are simply never read into the command struct; a
        // key that is absent entirely answers None.
        assert_eq!(frontmatter_value(&frontmatter, "missing"), None);
        assert!(body.starts_with("Body here."));
    }

    #[test]
    fn unterminated_frontmatter_degrades_to_body() {
        let (frontmatter, body) = split_frontmatter("---\ndescription: oops\nno terminator");
        assert!(frontmatter.is_empty());
        assert!(body.starts_with("---\n"));
    }
}
