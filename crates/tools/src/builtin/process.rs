use super::*;
// ──────────────────────────── Process Exec Tool ────────────────────────────

#[derive(Debug, Clone)]
pub struct ProcessExecTool;

#[derive(Deserialize, Serialize)]
pub struct ExecParams {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub working_dir: Option<PathBuf>,
    /// Explicit network request. The sandbox denies connectivity by default
    /// (the operator policy's `network` column decides per rule); this flag
    /// asks the approval gate for a one-shot grant on top of whatever the
    /// rule allows. See the escalation logic in `execute`.
    #[serde(default)]
    pub network: bool,
    /// Launch without blocking: the sandboxed child outlives this tool call,
    /// streams stdout+stderr to its spool file, and the model collects the
    /// result later (`process_control` or a boundary completion notice).
    /// Admission above is identical to foreground; `timeout_seconds` changes
    /// meaning from wait-at to kill-at.
    #[serde(default)]
    pub background: bool,
}

/// Map a policy rule's workspace column onto the sandbox mount. Shared by
/// both spawn paths so they cannot drift.
fn policy_workspace_access(access: CommandWorkspaceAccess) -> WorkspaceAccess {
    match access {
        CommandWorkspaceAccess::ReadOnly => WorkspaceAccess::ReadOnly,
        CommandWorkspaceAccess::ReadWrite => WorkspaceAccess::ReadWrite,
        CommandWorkspaceAccess::None => WorkspaceAccess::None,
    }
}

/// The sandbox rung a `CommandAccess` classification spawns at. Plan mode
/// clamps to read-only: the hold governs file effects. Shared by both spawn
/// paths so the clamp can never drift between them.
fn guarded_workspace_access(access: CommandAccess, plan_mode: bool) -> WorkspaceAccess {
    match access {
        CommandAccess::WorkspaceReadWrite if !plan_mode => WorkspaceAccess::ReadWrite,
        _ => WorkspaceAccess::ReadOnly,
    }
}

/// The execution shape `execute` adjudicated for a call: which sandbox rung
/// spawns the child, with what network grant. Shared by the foreground
/// wait-path and the background launch-path so the two can never drift.
enum ExecPlan {
    Policy {
        workspace_access: CommandWorkspaceAccess,
        allow_network: bool,
        timeout_secs: u64,
    },
    FullAccess {
        timeout_secs: u64,
    },
    Allowlist {
        access: CommandAccess,
        allow_network: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandAccess {
    /// Pure inspection (`echo`, `pwd`, …): no filesystem reach, host exec.
    Pure,
    /// A read-only command: the sandbox clamps the workspace to a read mount.
    WorkspaceReadOnly,
    /// A path-shaped command admitted beneath `[security] sandbox_read_roots`.
    /// Its argv is unreadable to the arg check (the binary decides), so the
    /// sandbox grants a writable workspace and the approval gate prices the
    /// call — the same rung a `read_write` policy row runs at.
    WorkspaceReadWrite,
}

const GIT_READ_ONLY_SUBCOMMANDS: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "branch",
    "rev-parse",
    "blame",
    "cat-file",
    "describe",
    "for-each-ref",
    "fsck",
    "ls-files",
    "ls-tree",
    "reflog",
    "shortlog",
];
/// `git worktree` subcommands that only read. `worktree` itself stays out of
/// [`GIT_READ_ONLY_SUBCOMMANDS`] because `add`/`remove`/`prune` mutate the
/// repo and the gate checks the subcommand word alone.
const GIT_WORKTREE_READ_ONLY_SUBCOMMANDS: &[&str] = &["list"];

fn command_access(command: &str) -> Option<CommandAccess> {
    match command {
        "echo" | "pwd" | "date" | "whoami" | "sleep" => Some(CommandAccess::Pure),
        "ls" | "cat" | "grep" | "find" | "head" | "tail" | "wc" | "sort" | "uniq" | "jq"
        | "sqlite3" | "git" | "which" | "du" | "file" | "stat" | "diff" | "tree" | "xcrun" => {
            Some(CommandAccess::WorkspaceReadOnly)
        }
        _ => None,
    }
}

/// Only admit programs without output-file operands. In particular, sort,
/// uniq, tree, file and find can write via flags or positional arguments.
const PARALLEL_READ_ONLY_COMMANDS: &[&str] = &[
    "ls", "cat", "grep", "head", "tail", "wc", "jq", "which", "du", "stat",
];

/// A subcommand gate alone admits writes such as branch creation, reflog
/// deletion and diff --output. Keep unfamiliar forms ordered.
fn parallel_git_read(args: &[String]) -> bool {
    match args {
        [command, rest @ ..] if command == "status" => rest.iter().all(|arg| {
            matches!(
                arg.as_str(),
                "-s" | "-b" | "-sb" | "--short" | "--branch" | "--porcelain"
            )
        }),
        [command, action] if command == "worktree" => action == "list",
        [command] => matches!(command.as_str(), "diff" | "log" | "show" | "ls-files"),
        _ => false,
    }
}

/// Whether this invocation is provably read-only: a pure/read-only command
/// name, no network escalation, no background launch, and no restricted or
/// blocked flag. Anything uncertain stays serial.
fn read_only_invocation(params: &serde_json::Value) -> bool {
    let Ok(mut params) = serde_json::from_value::<ExecParams>(params.clone()) else {
        return false;
    };
    normalize_exec_params(&mut params);
    if params.network || params.background {
        return false;
    }
    let (command, args) =
        shared::command_policy::resolve_env_invocation(&params.command, &params.args);
    if has_path_separator(command) {
        return false;
    }
    match command_access(command) {
        Some(CommandAccess::Pure) => command != "date" || args.is_empty(),
        Some(CommandAccess::WorkspaceReadOnly) => {
            if command == "git" {
                return parallel_git_read(args)
                    && validate_git_args(args).is_ok()
                    && flags_are_read_only(command, args);
            }
            PARALLEL_READ_ONLY_COMMANDS.contains(&command) && flags_are_read_only(command, args)
        }
        _ => false,
    }
}

/// Whether an argv carries none of the blocked argument patterns and none of
/// the command's restricted flags (`find -delete`, `grep -f`, `git -c`, …).
fn flags_are_read_only(command: &str, args: &[String]) -> bool {
    if args.iter().any(|arg| {
        BLOCKED_ARG_PATTERNS
            .iter()
            .any(|blocked| arg.contains(blocked))
    }) {
        return false;
    }
    let Some((_, flags)) = RESTRICTED_FLAGS.iter().find(|(name, _)| *name == command) else {
        return true;
    };
    !args.iter().any(|arg| {
        flags
            .iter()
            .any(|flag| arg == flag || arg.starts_with(&format!("{flag}=")))
    })
}

/// Commands that are allowed but have restricted dangerous flags.
/// Maps command name to flags that are explicitly blocked.
const RESTRICTED_FLAGS: &[(&str, &[&str])] = &[
    ("find", &["-delete", "-exec", "-execdir", "-ok"]),
    ("grep", &["-f", "--file"]),
    ("jq", &["-f", "--from-file"]),
    (
        "git",
        &[
            "-c",
            "--config-env",
            "-C",
            "--exec-path",
            "--git-dir",
            "--work-tree",
        ],
    ),
];

/// Patterns in arguments that are always blocked: null bytes and newlines,
/// both dangerous in direct exec. Shell metacharacters (`;`, `|`,
/// `&&`, `>`, etc.) are NOT blocked because `process_exec` spawns the child
/// via `Command::new(path).args(argv)` — a direct exec with no shell — so
/// metacharacters in arguments are literal characters, not command separators.
/// Blocking them prevented legitimate inline-Python verification (`python3 -c
/// "import sys; sys.path..."`) in benchmark cells and routine exploratory
/// Commands (audit: 27 blocks on `;` in a 6-profile sweep, all on
/// harmless inline Python). The real injection surface (shell interpretation)
/// does not exist on this code path.
const BLOCKED_ARG_PATTERNS: &[&str] = &[
    // Null bytes (can truncate arguments in C-level string processing)
    "\0",
    // Newlines (some programs split arguments on them — command injection
    // into the child's own parser, e.g. `git` `-c` keys)
    "\n", "\r",
];

/// Maximum combined length of all arguments
const MAX_ARGS_TOTAL_LEN: usize = 10_000;
/// Maximum number of arguments
const MAX_ARGS_COUNT: usize = 50;
/// Shell syntax in argv[0]. `process_exec` spawns the executable directly — no
/// shell, no pipes, no chaining — so these spellings are a call-shape mistake
/// (`curl|bash`), not a pipeline the tool could honor.
const SHELL_METACHARACTERS: &[char] = &[
    '|', ';', '&', '$', '`', '<', '>', '(', ')', '\n', '\r', '\0', ' ', '\t',
];

/// argv[0] names a file rather than an executable on PATH. Such a command is
/// admitted by *what the file is* ([`validate_command_with_roots`] →
/// [`validate_path_command`]) and resolved against the working directory at
/// spawn time (`resolve_command_path_from`), never looked up on PATH.
fn has_path_separator(command: &str) -> bool {
    command.contains('/') || command.contains('\\')
}

/// Validate a command name for execution safety. Returns the command access
/// level when safe. Plain names only — a path-shaped command is a file, and
/// files take the separate admission in [`validate_command_with_roots`].
pub(super) fn validate_command(command: &str) -> Result<CommandAccess> {
    if has_path_separator(command) {
        return Err(Error::Tool(format!(
            "Command '{command}' must be a plain command name, not a path: this tool resolves \
             `command` through PATH. Name the executable and pass the path in `args` (command \
             `bash`, args [\"{command}\"]), or give the file's absolute path when it sits inside \
             the workspace or under [security] sandbox_read_roots, which admits it directly."
        )));
    }
    if let Some(metacharacter) = command
        .chars()
        .find(|character| SHELL_METACHARACTERS.contains(character))
    {
        return Err(Error::Tool(format!(
            "Command '{command}' contains shell syntax ('{metacharacter}'), but process_exec \
             runs one executable with its own argv — there is no shell to pipe, chain, or \
             expand. Call the executable directly and put each argument in `args`."
        )));
    }
    if let Some(access) = command_access(command) {
        return Ok(access);
    }

    let allowed = [
        "echo", "pwd", "date", "whoami", "sleep", "ls", "cat", "grep", "find", "head", "tail",
        "wc", "sort", "uniq", "jq", "sqlite3", "git", "which", "du", "file", "stat", "diff",
        "tree", "xcrun",
    ];
    Err(Error::Tool(format!(
        "Command '{}' is not in the safe allowlist. Allowed: {}",
        command,
        allowed.join(", ")
    )))
}

/// Admission for the exec path: a plain command name takes the allowlist rule
/// ([`validate_command`]); a path-shaped command is admitted by the file it
/// names ([`validate_path_command`]), resolved against the call's working
/// directory — the directory the sandbox already jails, so the check and the
/// mount agree.
pub(super) fn validate_command_with_roots(
    command: &str,
    workspace: &Path,
    working_dir: &Path,
    write_roots: &[PathBuf],
    read_roots: &[PathBuf],
) -> Result<CommandAccess> {
    if has_path_separator(command) {
        return validate_path_command(command, workspace, working_dir, write_roots, read_roots);
    }
    validate_command(command)
}

/// A path-shaped command names a file, so the file is the access identity:
/// `scripts/check-worktree.sh`, `./target/debug/probe`, and
/// `/Applications/Xcode.app/…/simctl` are admitted when the resolved file is
/// executable and sits inside a sandbox tree — a writable root (the workspace
/// and any declared additional workspace) or an operator-declared
/// `[security] sandbox_read_roots` entry, the same declarations that render the
/// profile's grants. A relative path resolves against the working directory,
/// which is jailed to those writable roots, so shape alone rejects nothing.
/// Each rejection names the lever that admits the file, because a model that
/// reads "not in the safe allowlist" retries shapes that cannot succeed.
fn validate_path_command(
    command: &str,
    workspace: &Path,
    working_dir: &Path,
    write_roots: &[PathBuf],
    read_roots: &[PathBuf],
) -> Result<CommandAccess> {
    let raw = Path::new(command);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        working_dir.join(raw)
    };
    let resolved = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.clone());
    if !resolved.is_file() {
        return Err(Error::Tool(format!(
            "Command '{command}' names no file: '{}' does not exist. A path-shaped command \
             resolves against the working directory ({}); check the spelling, or name the \
             executable and let PATH resolve it.",
            resolved.display(),
            working_dir.display()
        )));
    }
    if !is_runnable_candidate(&resolved) {
        return Err(Error::Tool(format!(
            "Command '{command}' resolves to '{}', which is not executable. Make it executable, \
             or run it through its interpreter: command `bash`, args [\"{command}\"].",
            resolved.display()
        )));
    }
    let inside_write_root = write_roots.iter().any(|root| {
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        resolved.starts_with(&canonical)
    });
    if !inside_write_root && !read_roots.iter().any(|root| resolved.starts_with(root)) {
        return Err(Error::Tool(format!(
            "Command '{command}' resolves to '{}', which is outside the workspace and outside \
             every [security] sandbox_read_roots entry, so the sandbox cannot run it. Declare its \
             directory there (an absolute, non-masked path), or run it through its interpreter \
             with the path in `args` (command `bash`) under prompt/workspace approval.",
            resolved.display()
        )));
    }
    masked_state_denial(&sandbox_mask_paths(workspace), &resolved, raw, "executable")?;
    Ok(CommandAccess::WorkspaceReadWrite)
}

/// The spellings a masked operator-state root takes inside a command line: the
/// resolved absolute path, its `~` / `$HOME` / `${HOME}` forms, and — when the
/// root sits under `$HOME` with a multi-segment tail — the home-relative tail,
/// which is what survives a shell composing the path from an expanded variable.
/// A single-segment tail (`.oxagent`) stays out: it is also the workspace-level
/// artifact directory every legitimately-issued command names.
fn masked_path_spellings(masks: &[PathBuf], home: Option<&Path>) -> Vec<String> {
    let mut spellings: Vec<String> = Vec::new();
    for mask in masks {
        push_unique(&mut spellings, mask.to_string_lossy().to_string());
        let Some(home) = home else { continue };
        let Ok(tail) = mask.strip_prefix(home) else {
            continue;
        };
        let tail = tail.to_string_lossy();
        if tail.is_empty() {
            continue;
        }
        push_unique(&mut spellings, format!("~/{tail}"));
        push_unique(&mut spellings, format!("$HOME/{tail}"));
        push_unique(&mut spellings, format!("${{HOME}}/{tail}"));
        if tail.contains('/') {
            push_unique(&mut spellings, format!("/{tail}"));
            push_unique(&mut spellings, tail.to_string());
        }
    }
    spellings
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// Deny a command whose command line names a masked operator-state path.
///
/// The path validators below only inspect arguments that ARE paths, so a path
/// carried inside a script body — `python3 -c "open('…/secrets.json')"`, or the
/// same wrapped in `bash -c` — reaches none of them, and under full access no
/// sandbox rung stands behind the argv either. Reading the command line is the
/// one check that survives every rung, so it runs before the plan is chosen.
/// Matching is case-insensitive because the default macOS filesystem is: a
/// case-folded spelling addresses the same file.
fn masked_state_command_denial(
    masks: &[PathBuf],
    home: Option<&Path>,
    command: &str,
    args: &[String],
) -> Option<String> {
    if masks.is_empty() {
        return None;
    }
    let mut line = String::from(command);
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    let line = line.to_lowercase();
    masked_path_spellings(masks, home)
        .into_iter()
        .find(|spelling| line.contains(&spelling.to_lowercase()))
        .map(|spelling| {
            shared::workspace::masked_state_denial_message(
                Path::new(&spelling),
                "readable by a process_exec command",
            )
        })
}

/// The `$HOME` a shell inside this process would expand `~` to, when it is set.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn validate_path_operand(workspace: &Path, read_roots: &[PathBuf], arg: &str) -> Result<()> {
    if arg == "-" {
        return Ok(());
    }
    if arg.starts_with('~') {
        return Err(Error::Tool(format!(
            "Path '{}' is not allowed. Use a workspace-relative path instead.",
            arg
        )));
    }
    // Workspace operands (the mount's core grant) stay on the write-path
    // check: containment plus the escape guards. The operand is resolved
    // against the workspace and normalized first, so an in-tree `../` names
    // the file it resolves to instead of being refused for the component:
    // `docs/../Cargo.toml` is the workspace's own manifest. Normalizing before
    // the join would drop a leading `../` instead of consuming a real
    // component, so an escaping operand still leaves the roots and still fails
    // containment below.
    let joined = if Path::new(arg).is_absolute() {
        PathBuf::from(arg)
    } else {
        workspace.join(arg)
    };
    let operand = normalize_parent_segments(&joined);
    let contained = sandbox_write_path(workspace, &[], &operand, false, false);
    if contained.is_ok() {
        return Ok(());
    }
    // Read roots: a read-only command's operands may name what the
    // operator declared under `[security] sandbox_read_roots`, aligned with
    // the read grants the sandbox profile now renders. Masked operator state
    // stays denied — this check is the second gate behind config validation,
    // which already rejects read roots overlapping the masked set.
    let resolved = operand.canonicalize().unwrap_or(operand);
    if read_roots.iter().any(|root| resolved.starts_with(root)) {
        return masked_state_denial(
            &sandbox_mask_paths(workspace),
            &resolved,
            Path::new(arg),
            "read",
        )
        .map(|_| ());
    }
    // Not contained, not a declared read root: surface the containment error
    // with the levers named.
    Err(Error::Tool(format!(
        "{underlying} Read-only commands also accept paths under [security] \
         sandbox_read_roots; to run commands inside a tree, add it as an \
         additional workspace root; the read/grep/glob tools resolve any \
         on-disk path without any declaration.",
        underlying = contained.unwrap_err(),
    )))
}

fn validate_simple_path_args(
    workspace: &Path,
    read_roots: &[PathBuf],
    args: &[String],
) -> Result<()> {
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        validate_path_operand(workspace, read_roots, arg)?;
    }
    Ok(())
}

fn validate_grep_args(workspace: &Path, read_roots: &[PathBuf], args: &[String]) -> Result<()> {
    let mut pattern_seen = false;
    let mut skip_next = false;

    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(
            arg.as_str(),
            "-e" | "--regexp"
                | "-m"
                | "--max-count"
                | "-A"
                | "--after-context"
                | "-B"
                | "--before-context"
                | "-C"
                | "--context"
        ) {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        if !pattern_seen {
            pattern_seen = true;
            continue;
        }
        validate_path_operand(workspace, read_roots, arg)?;
    }

    Ok(())
}

fn validate_find_args(workspace: &Path, read_roots: &[PathBuf], args: &[String]) -> Result<()> {
    for arg in args {
        if arg.starts_with('-') || arg == "(" || arg == "!" {
            break;
        }
        validate_path_operand(workspace, read_roots, arg)?;
    }
    Ok(())
}

fn validate_jq_args(workspace: &Path, read_roots: &[PathBuf], args: &[String]) -> Result<()> {
    let mut filter_seen = false;
    let mut skip_next = false;

    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(
            arg.as_str(),
            "-L" | "--arg" | "--argjson" | "--slurpfile" | "--rawfile"
        ) {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        if !filter_seen {
            filter_seen = true;
            continue;
        }
        validate_path_operand(workspace, read_roots, arg)?;
    }

    Ok(())
}

fn validate_sqlite_args(workspace: &Path, read_roots: &[PathBuf], args: &[String]) -> Result<()> {
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        validate_path_operand(workspace, read_roots, arg)?;
        break;
    }
    Ok(())
}

fn validate_diff_args(workspace: &Path, read_roots: &[PathBuf], args: &[String]) -> Result<()> {
    let mut path_count = 0;
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        path_count += 1;
        if path_count > 2 {
            return Err(Error::Tool(
                "diff is limited to comparing two workspace paths".to_string(),
            ));
        }
        validate_path_operand(workspace, read_roots, arg)?;
    }
    Ok(())
}

/// `xcrun`'s read-only surface for the static allowlist, mirroring the git
/// gate: the SDK/toolchain probes and the pure `simctl` inspection verbs run
/// float-free; everything else — device mutation (`boot`, `shutdown`,
/// `install`, `launch`, `terminate`), artifact capture (`io … screenshot`), a
/// process spawn inside the simulator, or executing a toolchain binary
/// (`xcrun swiftc …`) — is rejected here so the operator command policy (and
/// its approval floater) prices it. `xcodebuild` deliberately stays off the
/// static allowlist: its common shapes build and test, which must float, and
/// its read-only shapes (`-list`, `-showBuildSettings`) are operator-policy
/// rows instead.
fn validate_xcrun_args(args: &[String]) -> Result<()> {
    let read_only_hint = "xcrun's read-only set here: --version, --find <tool>, \
         --show-sdk-path, --show-sdk-version, --sdk <name> --show-sdk-path, \
         simctl list, simctl status, simctl get_app_container. Simulator \
         lifecycle (boot/shutdown/install/launch/terminate), artifact capture \
         (simctl io), and toolchain execution run through the operator command \
         policy — under `prompt` they float an approval once per prefix.";
    match args.first().map(String::as_str) {
        None => Err(Error::Tool(format!(
            "xcrun requires a read-only invocation. {read_only_hint}"
        ))),
        Some("--version")
        | Some("--find")
        | Some("--show-sdk-path")
        | Some("--show-sdk-version") => Ok(()),
        Some("--sdk") => {
            // `--sdk <name> --show-sdk-path|--show-sdk-version` is the SDK
            // probe the Swift typecheck pattern builds on; the same leading
            // flag executing a tool (`xcrun --sdk X swiftc …`) must not ride
            // the probe's read-only classification.
            let is_probe = args.len() == 3
                && matches!(
                    args.get(2).map(String::as_str),
                    Some("--show-sdk-path") | Some("--show-sdk-version")
                );
            if is_probe {
                Ok(())
            } else {
                Err(Error::Tool(format!(
                    "xcrun --sdk may only carry a probe (--show-sdk-path/--show-sdk-version); \
                     executing a toolchain binary needs the operator command policy. \
                     {read_only_hint}"
                )))
            }
        }
        Some("simctl") => match args.get(1).map(String::as_str) {
            Some("list") | Some("status") | Some("get_app_container") => Ok(()),
            subcommand => Err(Error::Tool(format!(
                "xcrun simctl '{}' is outside the read-only set. {read_only_hint}",
                subcommand.unwrap_or("(none)")
            ))),
        },
        Some(first) => Err(Error::Tool(format!(
            "xcrun '{first}' executes a toolchain binary, which needs the operator command \
             policy (or an absolute-path alternative via approved_command_prefixes). \
             {read_only_hint}"
        ))),
    }
}

fn validate_git_args(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        return Err(Error::Tool(
            "git requires a read-only subcommand such as status, diff, log, or show".to_string(),
        ));
    };

    if subcommand.starts_with('-') {
        return Err(Error::Tool(
            "git global options are blocked; start with a read-only subcommand".to_string(),
        ));
    }
    if subcommand == "worktree" {
        match args.get(1).map(String::as_str) {
            Some(next) if GIT_WORKTREE_READ_ONLY_SUBCOMMANDS.contains(&next) => return Ok(()),
            _ => {
                return Err(Error::Tool(
                    "git worktree allows only 'worktree list';                      add/remove/prune mutate the repository"
                        .to_string(),
                ))
            }
        }
    }
    if !GIT_READ_ONLY_SUBCOMMANDS.contains(&subcommand.as_str()) {
        return Err(Error::Tool(format!(
            "git subcommand '{}' is blocked. Allowed: {}",
            subcommand,
            GIT_READ_ONLY_SUBCOMMANDS.join(", ")
        )));
    }

    Ok(())
}

fn validate_workspace_read_args(
    command: &str,
    args: &[String],
    workspace: &Path,
    read_roots: &[PathBuf],
) -> Result<()> {
    match command {
        "ls" | "cat" | "head" | "tail" | "wc" | "sort" | "uniq" | "du" | "file" | "stat"
        | "tree" => validate_simple_path_args(workspace, read_roots, args),
        "grep" => validate_grep_args(workspace, read_roots, args),
        "find" => validate_find_args(workspace, read_roots, args),
        "jq" => validate_jq_args(workspace, read_roots, args),
        "sqlite3" => validate_sqlite_args(workspace, read_roots, args),
        "diff" => validate_diff_args(workspace, read_roots, args),
        "git" => validate_git_args(args),
        "xcrun" => validate_xcrun_args(args),
        "which" => {
            for arg in args {
                validate_command(arg)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn command_exit_code(output: &str) -> Option<i32> {
    output
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("Exit code: "))
        .and_then(|code| code.trim().parse().ok())
}

/// Text cargo emits when a fetch never landed. `Updating crates.io index` is
/// deliberately absent: cargo prints it on a *successful* index refresh, so
/// counting it as a failure mislabels every cargo run that refreshes the index
/// and then exits non-zero — `cargo audit` with an advisory match is the common
/// case. The resulting "crates.io is unreachable, retry with `--offline`" hint
/// then steers the model into a mode that cannot resolve what the command had
/// already fetched, and a completed audit reads as an environment limitation.
const CARGO_NETWORK_FAILURE_MARKERS: [&str; 4] = [
    "Could not resolve host",
    "Couldn't resolve host",
    "spurious network error",
    "failed to download",
];

fn cargo_recovery_hint(command: &str, args: &[String], output: &str) -> Option<String> {
    if command != "cargo" {
        return None;
    }

    let network_failure = CARGO_NETWORK_FAILURE_MARKERS
        .iter()
        .any(|marker| output.contains(marker));
    let offline_cache_failure =
        output.contains("no matching package named") || output.contains("offline mode");
    if !network_failure && !offline_cache_failure {
        return None;
    }

    let subcommand = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("the Cargo subcommand");
    if offline_cache_failure && !network_failure {
        return Some(format!(
            "Cargo offline resolution is unavailable for `{subcommand}` because a dependency is missing from the local cache. Stop and report the exact package; do not retry variants, inspect target/ or Cargo.lock, or use a shell wrapper."
        ));
    }

    Some(format!(
        "Cargo could not reach crates.io. Retry once as `cargo {subcommand} ... --offline`; if offline mode reports a missing cached package, stop and report that environment limitation instead of probing target/ or using a shell wrapper."
    ))
}

/// True for `sh -c '<script>'`-shaped invocations (also `bash -lc`, `zsh
/// -c`, …): the executable the policy matches is the shell, and no rule can
/// ever admit it, because a shell rule would allow arbitrary scripts. Used
/// only to steer the denial message — the wrapper itself stays unmatched.
fn carries_shell_script(command: &str, args: &[String]) -> bool {
    if !matches!(command, "sh" | "bash" | "zsh" | "dash" | "ksh") {
        return false;
    }
    // Short option clusters only: `-lc` carries the script the way `-c`
    // does, while long options (`--norc`) may contain a bare `c` without
    // consuming a script argument.
    args.iter()
        .take_while(|arg| arg.starts_with('-') && arg.len() > 1)
        .any(|arg| !arg.starts_with("--") && arg[1..].contains('c'))
}

/// Teach the argument contract when a call fails in the exact shape misuse
/// Produces (`bash cat .gitignore` made bash interpret the
/// binary `/bin/cat` as a script → "cannot execute binary file"; `node check
/// f.mjs` made node resolve `check` as a module → "Cannot find module`). Without
/// the hint the model sees only the raw error and repeats the same class of
/// mistake within the run. Fires only on a shell
/// or interpreter command whose failure output matches a known misuse
/// signature, and the line is advisory — the command's own error stays.
fn exec_shape_recovery_hint(command: &str, args: &[String], output: &str) -> Option<String> {
    if !matches!(
        command,
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "node" | "python" | "python3"
    ) || args.is_empty()
    {
        return None;
    }
    let misuse_signature = output.contains("cannot execute binary file")
        || output.contains("Cannot find module")
        || output.contains("can't open file")
        || output.contains("No such file or directory: ");
    if !misuse_signature {
        return None;
    }
    Some(format!(
        "This looks like an argument-shape mistake, not a real failure: `command` takes a single executable and `args` carries the rest (you passed `{command}` with first arg `{}`). For a shell command use command `bash` with args [\"-c\", \"<one script string>\"]; for interpreters pass the script path as the first arg (e.g. command `node`, args [\"--check\", \"file.mjs\"]).",
        args[0].replace('`', "'")
    ))
}

/// Network-denial recovery hint (the voxelcraft e2e failure): a command that
/// died on DNS/connectivity inside the no-network sandbox otherwise reads as
/// "the network is broken", and the model pivots to workarounds — CDN imports,
/// vendored copies — that hide the real capability gap from the operator.
/// The hint names the sanctioned path: one explicit `network: true` retry,
/// which floats the grant to the operator. Fires only on failed commands and
/// only for conservative DNS/connectivity signatures; suppressed when the
/// command already ran with network (a real outage then, not the sandbox).
fn network_denial_hint(output: &str) -> Option<String> {
    const SIGNATURES: &[&str] = &[
        "Could not resolve host",
        "Temporary failure in name resolution",
        "nodename nor servname provided",
        "Network is unreachable",
        "npm ERR! network",
        "ENOTFOUND",
    ];
    // Socket denies never trip the DNS signatures: a loopback connect/bind
    // under the no-network Seatbelt profile fails with EPERM before any name
    // resolution. The deny needs a socket-ish word alongside it — bare
    // "Operation not permitted" also fronts plain filesystem denials, which
    // the network retry cannot fix. Python renders `PermissionError: [Errno 1]
    // Operation not permitted` inside a socket.py traceback or
    // `<urlopen error [Errno 1] ...>`; node prints `listen EPERM`; Go prints
    // `bind: operation not permitted`.
    let socket_denied = (output.contains("Operation not permitted")
        || output.contains("operation not permitted")
        || output.contains("EPERM"))
        && (output.contains("socket")
            || output.contains("connect")
            || output.contains("bind")
            || output.contains("urlopen")
            || output.contains("listen"));
    let denied = SIGNATURES
        .iter()
        .any(|signature| output.contains(signature))
        || socket_denied;
    denied.then(|| {
        "The sandbox denied network access for this command. If it genuinely needs the \
         network (package install, registry or API fetch, or a loopback/localhost \
         probe), retry ONCE with `network: true` \
         in the process_exec arguments — the operator confirms the grant on the approval \
         floater. Do not retry the same command unchanged, and do not silently fall back \
         to CDN imports or vendored copies; if the grant is denied, report the blocker \
         and continue offline."
            .to_string()
    })
}

/// The unattended escalation denial. An unwatched run never widens its own
/// policy — the same invariant that keeps the unmatched-command fallthrough
/// hard-denied under Unattended — so the network ask names the three real
/// escape hatches instead of pretending the sandbox will relent.
fn network_escalation_denial(command: &str, args: &[String]) -> Error {
    Error::Tool(format!(
        "Command '{} {}' requested network access (network: true), but this run is \
         unattended: an unwatched run never widens its command policy. Ask the operator \
         to either add `network = true` to the '{}' rule under \
         [[security.command_policy]], run the session with approval_policy = \"prompt\" \
         or \"workspace\" so the fetch can be confirmed on the floater, or switch the \
         session to the full-access sandbox profile.",
        command,
        args.join(" "),
        command
    ))
}

fn normalize_exec_params(params: &mut ExecParams) {
    // Models routinely pass the whole command line in `command`; split it so
    // the policy matcher compares the executable against argv[0].
    let trimmed = params.command.trim();
    if trimmed.contains(char::is_whitespace) {
        let mut tokens = trimmed.split_whitespace();
        if let Some(executable) = tokens.next() {
            let mut combined: Vec<String> = tokens.map(str::to_string).collect();
            combined.append(&mut params.args);
            params.command = executable.to_string();
            params.args = combined;
        }
    } else {
        params.command = trimmed.to_string();
    }

    // Models sometimes put the executable in both fields. Drop exactly one
    // duplicated leading executable; this is an unambiguous argv repair.
    if params
        .args
        .first()
        .is_some_and(|arg| arg == &params.command)
    {
        params.args.remove(0);
    }
}

/// The blocked-argument rejection, split by pattern class so each case names
/// its own FIX: newline payloads (the dominant block — inline multi-line
/// interpreter scripts) get the two-call script-file escape, with the
/// conventional probe location named so the retry is exact; every other
/// pattern keeps the generic fix plus the sanctioned read tools, which take
/// the same intent without the argv guards. A rejection that says how to
/// proceed is read once and never re-tried.
pub(super) fn blocked_pattern_error(arg_index: usize, pattern: &str) -> Error {
    let display = if pattern.is_empty() { "\\0" } else { pattern };
    if pattern == "\n" || pattern == "\r" {
        return Error::Tool(format!(
            "Argument {} contains blocked pattern '{}'. Rewrite the argument without it — \
             newlines are rejected before exec, and retrying the same arguments cannot \
             succeed. The sanctioned shape for a multi-line script is two calls: `write` the \
             script to a workspace file (analysis probes conventionally live in \
             docs/scratch/harnesses/<name>/ — `write` creates the directories), then \
             `process_exec` that file (python3 <path>, bash <path>, node <path>). For reading \
             or searching files, `read`, `grep`, and `glob` take the same intent without the \
             argv guards.",
            arg_index, display
        ));
    }
    Error::Tool(format!(
        "Argument {} contains blocked pattern '{}'. Rewrite the argument without it — null \
         bytes and newlines are rejected before exec, and retrying the same arguments cannot \
         succeed. For reading/searching files, use the sanctioned tools instead of the shell: \
         `read` (paths + line ranges), `grep`, `glob`, or `summarize_paths` (a directory tree \
         in one shot).",
        arg_index, display
    ))
}

/// The traversal refusal, which names the argument, the location it actually
/// resolves to, and the two ways forward. The verdict is a location, so the
/// message has to carry it: a refusal that only says "traversal" reads as "a
/// parent segment is forbidden", and the model rewrites a legal in-tree path
/// into a copy of the file it wanted.
fn traversal_error(index: usize, arg: &str, resolved: &Path, workspace: &Path) -> Error {
    Error::Tool(format!(
        "Argument {} ('{}') resolves to '{}', outside the workspace '{}'. A `..` segment is \
         allowed whenever the path it produces stays inside the workspace, an additional \
         workspace root, or a declared [security] sandbox_read_roots entry — the check is the \
         location, not the spelling. Retry with the same intent spelled as a path inside \
         those roots (relative to the command's working_dir), or read it with the \
         `read`/`grep`/`glob` tools, which resolve any on-disk path without a declaration.",
        index,
        arg,
        resolved.display(),
        workspace.display()
    ))
}

/// True when a token is nothing but a path spelling: separators, dots, and
/// name characters. A regex, a script body, or a flag value that happens to
/// carry `../` is the program's own grammar and names no location, so
/// resolving it would invent a refusal for an argument that never asked for a
/// file.
fn looks_like_path_operand(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'\\' | b'.' | b'-' | b'_' | b'+' | b'@')
        })
}

/// Resolve `.` and `..` textually, leaving a path with no parent components.
///
/// The write-jail primitive refuses a `..` component outright — correct for a
/// file operand, whose target must be a plain descendant, but wrong for the
/// location question this check asks: `docs/../Cargo.toml` is the workspace's
/// own manifest. Normalizing first hands that primitive the target instead of
/// the spelling. Existing targets canonicalize inside it, so the textual step
/// only decides paths that do not exist yet.
fn normalize_parent_segments(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    normalized
}

/// The traversal verdict for one argv value, or `None` when the value names no
/// location this layer may refuse.
///
/// Only operands that are shaped like a bare path and that carry a parent
/// segment (`../`, `..\`) are judged, so the accepted set can only grow: every
/// call that runs today still runs. A judged operand resolves against the
/// command's own `working_dir` and is accepted wherever it lands inside the
/// workspace, an additional root, or a declared read root; only escapes are
/// refused. Absolute operands and script bodies stay unjudged — the sandbox
/// profile and the write jail bound those, and an argv check cannot: a script
/// body reaches the same directory through `Path('..')` without ever spelling
/// a parent segment.
fn traversal_violation(
    index: usize,
    arg: &str,
    workspace: &Path,
    additional_roots: &[PathBuf],
    read_roots: &[PathBuf],
    cwd: &Path,
) -> Option<Error> {
    if !arg.contains("../") && !arg.contains("..\\") {
        return None;
    }
    if !looks_like_path_operand(arg) {
        return None;
    }
    let resolved = normalize_parent_segments(&cwd.join(arg));
    let canonical = resolved.canonicalize().unwrap_or_else(|_| resolved.clone());
    if read_roots.iter().any(|root| canonical.starts_with(root)) {
        return None;
    }
    if sandbox_write_path(workspace, additional_roots, &resolved, false, false).is_ok() {
        return None;
    }
    Some(traversal_error(index, arg, &canonical, workspace))
}

/// The restricted-flag rejection, split by flag intent so each case names
/// its sanctioned shape: git's repository-location flags (`-C`, `--git-dir`,
/// `--work-tree`) reduce to the tool's `working_dir` parameter, git's
/// per-invocation config (`-c`, `--config-env`) has no path through this
/// tool, and everything else gets the retry-without-it fix.
fn restricted_flag_error(command: &str, arg: &str, blocked: &str) -> Error {
    if command == "git" && matches!(blocked, "-C" | "--git-dir" | "--work-tree") {
        return Error::Tool(format!(
            "Flag '{}' is not allowed for '{}'. Point the tool's `working_dir` parameter \
             at the target repository instead — it sets the directory git runs in, which \
             is what '{}' was for — and retry without the flag.",
            arg, command, blocked
        ));
    }
    if command == "git" && matches!(blocked, "-c" | "--config-env") {
        return Error::Tool(format!(
            "Flag '{}' is not allowed for '{}'. Per-invocation git config has no path \
             through this tool — plain 'git <command>' runs with the repository's \
             committed config, and retrying with the flag cannot succeed.",
            arg, command
        ));
    }
    Error::Tool(format!(
        "Flag '{}' is not allowed for '{}'. Restricted flags are rejected before exec — \
         retry without it; retrying the same arguments cannot succeed.",
        arg, command
    ))
}

/// Validate arguments for null bytes, newlines, and a path operand that
/// resolves outside the roots. Shell metacharacters are not blocked — see
/// [`BLOCKED_ARG_PATTERNS`] for the rationale.
///
/// The no-declared-roots shape, for tests and callers that have no live
/// config; the exec paths call [`validate_args_in_dir`] with the operator's
/// `[security] sandbox_read_roots` and the command's resolved `working_dir`.
/// Relative operands resolve against the workspace root here.
#[cfg(test)]
pub(super) fn validate_args(
    command: &str,
    args: &[String],
    workspace: &Path,
    access: CommandAccess,
) -> Result<()> {
    validate_args_in_dir(command, args, workspace, &[], &[], workspace, access)
}

/// [`validate_args`] with the roots a relative operand can land in
/// (`workspace` ∪ `additional_roots` ∪ `read_roots`) and the directory the
/// child actually starts in. A parent segment is judged by where it resolves,
/// so `cwd` decides the verdict: `../scripts/x.sh` from a worktree subdirectory
/// is inside the tree, and the same spelling from the workspace root is not.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_args_in_dir(
    command: &str,
    args: &[String],
    workspace: &Path,
    additional_roots: &[PathBuf],
    read_roots: &[PathBuf],
    cwd: &Path,
    access: CommandAccess,
) -> Result<()> {
    if args.len() > MAX_ARGS_COUNT {
        return Err(Error::Tool(format!(
            "Too many arguments ({}). Maximum is {}.",
            args.len(),
            MAX_ARGS_COUNT
        )));
    }

    let total_len: usize = args.iter().map(|a| a.len()).sum();
    if total_len > MAX_ARGS_TOTAL_LEN {
        return Err(Error::Tool(format!(
            "Arguments too long ({} chars). Maximum is {}. One argument is a payload, not a \
             script file: `write` the script to a workspace file (analysis probes \
             conventionally live in docs/scratch/harnesses/<name>/ — `write` creates the \
             directories) and `process_exec` that file (python3 <path>, bash <path>), or \
             narrow the command. Trimming the same payload by hand loses what it was for.",
            total_len, MAX_ARGS_TOTAL_LEN
        )));
    }

    // `gh pr create --body` carries Markdown as one direct argv value. It is
    // not interpreted by a shell, so allow its formatting characters while
    // retaining the null-byte guard below. All other arguments keep the
    // existing injection protection.
    let pr_body_index = is_pull_request_create(command, args).then(|| pr_body_arg_index(args));

    // Check each argument for blocked patterns
    for (i, arg) in args.iter().enumerate() {
        if pr_body_index.flatten() == Some(i) {
            if arg.contains('\0') {
                return Err(Error::Tool(
                    "PR body contains a null byte and cannot be passed to gh".to_string(),
                ));
            }
            continue;
        }
        let newline_exempt = newline_exempt_payload(command, args, i);
        if let Some(error) =
            traversal_violation(i + 1, arg, workspace, additional_roots, read_roots, cwd)
        {
            return Err(error);
        }
        for pattern in BLOCKED_ARG_PATTERNS {
            if newline_exempt && (*pattern == "\n" || *pattern == "\r") {
                continue;
            }
            if arg.contains(pattern) {
                return Err(blocked_pattern_error(i + 1, pattern));
            }
        }
    }

    // Check command-specific restricted flags
    for &(cmd, flags) in RESTRICTED_FLAGS {
        if command == cmd {
            // git's restricted flags are its *global* flags, which is where a
            // config override or a repository location must appear: before the
            // subcommand word. Past it the same spelling belongs to that
            // subcommand (`git switch -c <branch>`, `git grep -c`) and a
            // refusal would name a config override the call never made.
            let scanned = if command == "git" {
                args.iter().take_while(|arg| arg.starts_with('-')).count()
            } else {
                args.len()
            };
            for arg in &args[..scanned] {
                for &blocked in flags {
                    if arg == blocked || (arg.starts_with('-') && arg.starts_with(blocked)) {
                        return Err(restricted_flag_error(command, arg, blocked));
                    }
                }
            }
        }
    }

    if access == CommandAccess::WorkspaceReadOnly {
        validate_workspace_read_args(command, args, workspace, read_roots)?;
    }

    Ok(())
}

/// Resolve and validate the working directory stays within the workspace ∪
/// declared additional roots. `allow_outside` (full access outside plan mode)
/// lifts the containment but never the existence check.
fn validate_working_dir(
    workspace: &Path,
    additional_roots: &[PathBuf],
    allow_outside: bool,
    requested: Option<&Path>,
) -> Result<PathBuf> {
    validate_working_dir_with_masks(
        workspace,
        additional_roots,
        allow_outside,
        requested,
        &sandbox_mask_paths(workspace),
    )
}

/// [`validate_working_dir`] with the mask set supplied by the caller — the seam
/// tests use to pin the masked-cwd boundary without depending on the host's
/// real config/home state.
fn validate_working_dir_with_masks(
    workspace: &Path,
    additional_roots: &[PathBuf],
    allow_outside: bool,
    requested: Option<&Path>,
    masks: &[PathBuf],
) -> Result<PathBuf> {
    let working_dir = match requested {
        Some(p) => {
            let resolved = if p.is_absolute() {
                p.to_path_buf()
            } else {
                workspace.join(p)
            };
            if !allow_outside {
                // Canonicalize workspace/roots to resolve any symlinks/.. in
                // comparison.
                let canon_workspace = workspace
                    .canonicalize()
                    .unwrap_or_else(|_| workspace.to_path_buf());
                let canon_resolved = resolved.canonicalize().unwrap_or(resolved.clone());
                let accepted = canon_resolved.starts_with(&canon_workspace)
                    || canonical_write_roots(additional_roots)
                        .iter()
                        .any(|root| canon_resolved.starts_with(root));
                if !accepted {
                    return Err(Error::Tool(format!(
                        "Working directory '{}' resolves outside workspace — process_exec runs only inside the workspace (plus additional_workspaces roots). To inspect files out there, use the read/grep/glob tools: they resolve any on-disk path. To run commands in that tree, add it as an additional workspace root.",
                        resolved.display()
                    )));
                }
            }
            resolved
        }
        None => workspace.to_path_buf(),
    };

    if !working_dir.exists() {
        return Err(Error::Tool(format!(
            "Working directory '{}' does not exist",
            working_dir.display()
        )));
    }

    // A working directory inside the masked set reaches the same state as
    // naming the path: a `cd` there turns every later argument relative, so no
    // masked spelling appears in the argv at all. Full access lifts the
    // containment above, never this.
    masked_state_denial(
        masks,
        &working_dir,
        &working_dir,
        "readable as a working directory",
    )?;

    Ok(working_dir)
}

/// Full Access runs arbitrary executables on the host — the operator's own
/// terminal — so the only shape rejected here is an empty argv[0]. A
/// path-shaped command (`./scripts/check-worktree.sh`, `/opt/tool/bin/x`)
/// resolves against the working directory at spawn time
/// (`resolve_command_path_from`), exactly as a shell would, instead of being
/// refused for having a separator. Everything that bounds the call is
/// unchanged: masked-state denial runs on the argv, the working directory is
/// validated, args keep the traversal/null/newline guards, and the audit
/// warning still floats destructive actions under a human-in-the-loop policy.
fn validate_full_access_command(command: &str) -> Result<()> {
    if command.trim().is_empty() {
        return Err(Error::Tool("Command must name an executable".to_string()));
    }
    Ok(())
}

/// A path-shaped command is admitted as the file it names, so the executable
/// that actually runs is the one to check against the masked set: a `cd` into a
/// parent directory plus a relative path reaches the same file without ever
/// spelling the masked location in argv.
fn deny_masked_executable(workspace: &Path, command_path: &Path) -> Result<()> {
    masked_state_denial(
        &sandbox_mask_paths(workspace),
        command_path,
        command_path,
        "executable",
    )
}

fn is_pull_request_create(command: &str, args: &[String]) -> bool {
    command == "gh"
        && args.first().is_some_and(|arg| arg == "pr")
        && args.get(1).is_some_and(|arg| arg == "create")
}

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    args.iter().enumerate().find_map(|(index, arg)| {
        arg.strip_prefix(&prefix).or_else(|| {
            (arg == name)
                .then(|| args.get(index + 1).map(String::as_str))
                .flatten()
        })
    })
}

fn has_option(args: &[String], name: &str) -> bool {
    args.iter()
        .any(|arg| arg == name || arg.starts_with(&format!("{name}=")))
}

fn pr_body_arg_index(args: &[String]) -> Option<usize> {
    args.iter().enumerate().find_map(|(index, arg)| {
        if arg == "--body" {
            Some(index + 1)
        } else if arg.starts_with("--body=") {
            Some(index)
        } else {
            None
        }
    })
}

/// Shells whose program flag takes the script as its value.
const SCRIPT_SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh"];

/// Interpreters whose flag takes the whole program as its value.
const INLINE_PROGRAM_FLAGS: &[(&str, &[&str])] = &[
    ("python", &["-c"]),
    ("python3", &["-c"]),
    ("node", &["-e", "--eval", "-p", "--print"]),
    ("perl", &["-e", "-E"]),
    ("ruby", &["-e"]),
];

/// The flags `command` takes its inline program under, if it takes one.
fn inline_program_flags(command: &str) -> Option<&'static [&'static str]> {
    INLINE_PROGRAM_FLAGS.iter().find_map(|(name, flags)| {
        let exact = command == *name;
        // `python3.12` reaches the same `-c` program slot as `python3`.
        let versioned = command
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
        (exact || versioned).then_some(*flags)
    })
}

/// The index of the argument holding an inline program, when the command takes
/// one. A program is a value the child's own parser reads as a program, so a
/// newline in it is content, and direct exec never interprets it through a
/// shell — the same reason `git commit -m` is exempt. Every other argument
/// keeps the block, because a child that parses its value as a *stream* (a
/// `git -c` config, one key per line) turns a newline into another directive.
fn inline_program_index(command: &str, args: &[String]) -> Option<usize> {
    let shell = SCRIPT_SHELLS.contains(&command);
    let flags = inline_program_flags(command);
    if !shell && flags.is_none() {
        return None;
    }
    // Only leading flags count: once a non-flag argument appears, the program
    // is a file and no later value is a program slot. A shell's program follows
    // the first short-flag cluster containing `c` (`-c`, `-lc`, `-ec`, `-ic`
    // all invoke it); an interpreter's follows its own program flag.
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if !arg.starts_with('-') {
            return None;
        }
        let takes_program = if shell {
            !arg.starts_with("--") && arg.contains('c')
        } else {
            flags.is_some_and(|flags| flags.contains(&arg.as_str()))
        };
        if takes_program {
            return (index + 1 < args.len()).then_some(index + 1);
        }
        index += 1;
    }
    None
}

/// Arguments whose child treats the value as opaque multi-line content: an
/// inline program (a shell's `-c` script, an interpreter's `-c`/`-e` value) is
/// *supposed* to contain newlines, and `git commit -m` takes the message as one
/// literal value. Direct exec never interprets these through a shell, so the
/// newline block's injection scenario (a `git -c` value parsed as a config
/// stream, one key per line) does not apply to them — `git -c` itself stays
/// guarded by position, as does every other value argument. The null-byte
/// check still covers exempt arguments; the traversal verdict does not, because
/// a program body is not a path operand — it names no location to resolve.
pub(super) fn newline_exempt_payload(command: &str, args: &[String], index: usize) -> bool {
    if inline_program_index(command, args) == Some(index) {
        return true;
    }
    if command == "git" && args.first().is_some_and(|arg| arg == "commit") && index > 0 {
        let previous = &args[index - 1];
        if previous == "-m"
            || previous == "--message"
            || previous.starts_with("-m=")
            || previous.starts_with("--message=")
        {
            return true;
        }
        // `--message=<msg>` carries the payload in the flag argument itself.
        if args[index].starts_with("-m=") || args[index].starts_with("--message=") {
            return true;
        }
    }
    false
}

fn git_probe(workspace: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(workspace)
        .output()
        .map_err(|error| Error::Tool(format!("PR preflight could not run git: {error}")))?;
    if !output.status.success() {
        return Err(Error::Tool(format!(
            "PR preflight git command failed: git {}\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn resolve_pr_revision(workspace: &Path, revision: &str, label: &str) -> Result<String> {
    if revision.is_empty() || revision.starts_with('-') || revision.chars().any(char::is_whitespace)
    {
        return Err(Error::Tool(format!(
            "PR preflight received an invalid {label} revision `{revision}`"
        )));
    }
    git_probe(
        workspace,
        &["rev-parse", "--verify", &format!("{revision}^{{commit}}")],
    )
}

fn default_pr_base(workspace: &Path) -> Result<String> {
    for candidate in [
        "refs/remotes/origin/HEAD",
        "refs/heads/main",
        "refs/heads/master",
    ] {
        if let Ok(revision) = git_probe(workspace, &["rev-parse", "--verify", candidate]) {
            return Ok(revision);
        }
    }
    Err(Error::Tool(
        "PR preflight could not infer the base branch; pass `--base main` or `--base master` to `gh pr create`".to_string(),
    ))
}

fn changed_area(path: &str) -> String {
    let components: Vec<&str> = path.split('/').collect();
    let area = match components.as_slice() {
        ["crates", area, ..] | ["apps", area, ..] => *area,
        ["scripts", file, ..] => file.strip_suffix(".sh").unwrap_or(file),
        [file] => file.strip_suffix(".toml").unwrap_or(file),
        [area, ..] => *area,
        [] => path,
    };
    area.to_ascii_lowercase()
}

fn has_pr_section(body: &str, names: &[&str]) -> bool {
    body.lines().any(|line| {
        let normalized = line
            .trim()
            .trim_start_matches('#')
            .trim()
            .trim_matches('*')
            .trim()
            .trim_end_matches(':')
            .trim()
            .to_ascii_lowercase();
        names.iter().any(|name| normalized == *name)
    })
}

fn commit_subject_is_covered(subject: &str, body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    let terms: Vec<String> = subject
        .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .map(str::to_ascii_lowercase)
        .filter(|term| {
            term.len() >= 3
                && !matches!(
                    term.as_str(),
                    "add"
                        | "adds"
                        | "change"
                        | "changes"
                        | "fix"
                        | "set"
                        | "update"
                        | "with"
                        | "from"
                        | "the"
                        | "and"
                        | "for"
                        | "only"
                )
        })
        .collect();
    let required = terms.len().clamp(1, 2);
    terms
        .iter()
        .filter(|term| body.contains(term.as_str()))
        .count()
        >= required
}

fn validate_pr_description_text(
    body: &str,
    changed_files: &[String],
    commit_subjects: &[String],
) -> Result<()> {
    let mut missing = Vec::new();
    if !has_pr_section(body, &["summary"]) {
        missing.push("a `## Summary` section".to_string());
    }
    if !has_pr_section(body, &["changes", "what changed"]) {
        missing.push("a `## Changes` section".to_string());
    }
    if !has_pr_section(body, &["testing", "tests", "validation"]) {
        missing.push("a `## Testing` section (use `Not run` when appropriate)".to_string());
    }

    let body_lower = body.to_ascii_lowercase();
    let missing_areas: Vec<String> = changed_files
        .iter()
        .map(|file| (changed_area(file), file))
        .fold(
            Vec::<(String, &String)>::new(),
            |mut areas, (area, file)| {
                if !areas.iter().any(|(existing, _)| existing == &area) {
                    areas.push((area, file));
                }
                areas
            },
        )
        .into_iter()
        .filter(|(area, _)| !body_lower.contains(area))
        .map(|(area, _)| area)
        .collect();
    if !missing_areas.is_empty() {
        missing.push(format!(
            "coverage for changed areas: {}",
            missing_areas.join(", ")
        ));
    }

    let missing_commits: Vec<&str> = commit_subjects
        .iter()
        .filter(|subject| !commit_subject_is_covered(subject, body))
        .map(String::as_str)
        .collect();
    if !missing_commits.is_empty() {
        missing.push(format!(
            "coverage for commit(s): {}",
            missing_commits
                .iter()
                .map(|subject| format!("`{subject}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    if missing.is_empty() {
        return Ok(());
    }

    Err(Error::Tool(format!(
        "PR creation blocked by the description quality gate. The body must summarize the complete base-to-head change, not just the latest commit. Add {}. Inspect the full range with `git log BASE..HEAD` and `git diff BASE...HEAD`, then retry `gh pr create`. YOLO/unattended mode bypasses this gate.",
        missing.join("; ")
    )))
}

fn validate_pull_request_description(workspace: &Path, args: &[String]) -> Result<()> {
    let body = match (
        option_value(args, "--body"),
        option_value(args, "--body-file"),
    ) {
        (Some(_), Some(_)) => {
            return Err(Error::Tool(
                "PR creation must use either --body or --body-file, not both".to_string(),
            ));
        }
        (Some(body), None) => body.to_string(),
        (None, Some(path)) => {
            let path = sandbox_write_path(workspace, &[], Path::new(path), true, false)?;
            fs::read_to_string(&path).map_err(|error| {
                Error::Tool(format!(
                    "PR preflight could not read --body-file '{}': {error}",
                    path.display()
                ))
            })?
        }
        (None, None) if has_option(args, "--fill") || has_option(args, "--web") => {
            return Err(Error::Tool(
                "PR creation is blocked until the agent supplies an explicit --body; --fill/--web cannot be checked for complete change coverage".to_string(),
            ));
        }
        (None, None) => {
            return Err(Error::Tool(
                "PR creation requires an explicit --body or --body-file so the complete change can be audited".to_string(),
            ));
        }
    };

    let base = option_value(args, "--base")
        .map(str::to_string)
        .map_or_else(|| default_pr_base(workspace), Ok)?;
    let head = option_value(args, "--head").unwrap_or("HEAD");
    let base = resolve_pr_revision(workspace, &base, "base")?;
    let head = resolve_pr_revision(workspace, head, "head")?;
    let range = format!("{base}...{head}");
    let changed_files = git_probe(workspace, &["diff", "--name-only", "--no-renames", &range])?
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let commit_subjects = git_probe(
        workspace,
        &["log", "--format=%s", &format!("{base}..{head}")],
    )?
    .lines()
    .filter(|line| !line.is_empty())
    .map(str::to_string)
    .collect::<Vec<_>>();

    if changed_files.is_empty() {
        return Err(Error::Tool(
            "PR creation blocked because the requested base-to-head range has no changed files"
                .to_string(),
        ));
    }
    validate_pr_description_text(&body, &changed_files, &commit_subjects)
}

/// Return an operator-facing warning for full-access commands that are easy to
/// misuse or commonly associated with destructive behavior. These warnings
/// force an approval request even when a broad command prefix was approved.
/// `unattended` remains the explicit YOLO escape hatch.
pub(super) fn full_access_audit_warning(command: &str, args: &[String]) -> Option<&'static str> {
    let first = args.first().map(String::as_str);
    let has_force_flag = args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-f" | "-rf" | "--force" | "--force-with-lease" | "--hard" | "--delete"
        ) || arg.starts_with("--force=")
    });

    match command {
        "rm" | "rmdir" | "shred" | "truncate" | "dd" | "mkfs" | "diskutil" => {
            Some("destructive filesystem or disk operation")
        }
        "sudo" | "doas" => Some("privilege escalation"),
        "chmod" | "chown" | "kill" | "pkill" | "launchctl" => {
            Some("system or process state mutation")
        }
        "bash" | "sh" | "zsh" | "fish" | "python" | "python3" | "ruby" | "perl" | "osascript"
            if args
                .iter()
                .any(|arg| matches!(arg.as_str(), "-c" | "--command")) =>
        {
            Some("inline interpreter payload")
        }
        "git"
            if matches!(
                first,
                Some("reset" | "clean" | "restore" | "checkout" | "rebase")
            ) || (first == Some("push") && has_force_flag) =>
        {
            Some("potentially destructive Git history or worktree mutation")
        }
        "gh" if matches!(
            (first, args.get(1).map(String::as_str)),
            (Some("pr"), Some("merge" | "close" | "reopen"))
                | (Some("repo"), Some("delete"))
                | (Some("release"), Some("delete"))
        ) =>
        {
            Some("irreversible or externally visible GitHub mutation")
        }
        "docker" if matches!(first, Some("system" | "volume")) && has_force_flag => {
            Some("destructive Docker resource cleanup")
        }
        "curl" | "wget" | "nc" | "ssh" | "scp" => Some("external network or remote-system action"),
        _ if has_force_flag => Some("force flag may discard or overwrite data"),
        _ => None,
    }
}

/// Commit evidence: parse the summary
/// line a successful `git commit` prints — `[branch sha] subject`, also with
/// decorations (`[main (root-commit) sha] …`, `[(HEAD detached at x) sha] …`)
/// — so the run can surface "committed <sha> — <subject>" as a first-class
/// fact next to `files_changed` instead of leaving the landing buried in
/// command output. Pure text; the caller gates on the command being
/// `git commit` and a clean exit.
fn parse_commit_summary(output: &str) -> Option<(String, String)> {
    let line = output.lines().find(|l| l.trim_start().starts_with('['))?;
    let open = line.find('[')?;
    let close = line[open..].find(']')? + open;
    let header = &line[open + 1..close];
    let sha = header.split_whitespace().last()?;
    if sha.is_empty() || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((sha.to_string(), line[close + 1..].trim().to_string()))
}

#[async_trait]
impl Tool for ProcessExecTool {
    fn name(&self) -> &str {
        "process_exec"
    }

    fn dispatch_is_parallel_safe(&self, params: &serde_json::Value) -> bool {
        read_only_invocation(params)
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "process_exec",
            include_str!("../../../../prompts/process-exec-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Executable name or a file path; arguments go in `args`." },
                    "args": { "type": "array", "items": {"type": "string"}, "description": "Arguments only; do not repeat command here." },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 7200, "description": "Foreground: wait cap, clamped to 600. Background: kill-at deadline, clamped to [agent.loop] background_job_timeout_seconds." },
                    "background": { "type": "boolean", "description": "Launch without blocking: returns a job id and spool path immediately. Use for anything slow (build, tests, install), keep working, then collect with process_control. timeout_seconds is the kill-at deadline." },
                    "working_dir": { "type": "string" },
                    "network": { "type": "boolean", "description": "Set true only when the command genuinely needs network access; the description's network rule governs the grant." }
                },
                "required": ["command", "args"]
            }),
        )
        .with_short_description("Run a command in the sandboxed workspace.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let mut params: ExecParams =
            serde_json::from_value(params).map_err(|e| invalid_params("process_exec", &e))?;

        normalize_exec_params(&mut params);

        // A model that needs a per-call variable it cannot set any other way
        // reaches for `env VAR=… cmd`. That trampoline is transparent, but
        // every authorization decision below matches on the executable name —
        // so judging the wrapper would match no rule and drop the call to the
        // unknown-command path (a maximally permissive float under a
        // human-in-the-loop policy, a hard denial under unattended). Judge the
        // command that will actually run. The spawn itself keeps the original
        // argv, so the assignments still reach the child.
        let (effective_command, effective_args) =
            shared::command_policy::resolve_env_invocation(&params.command, &params.args);

        let preview = command_preview(&params.command, &params.args);
        let effective_preview = command_preview(effective_command, effective_args);
        let executable_preview = std::path::Path::new(effective_command)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| *name != effective_command)
            .map(|name| command_preview(name, effective_args));
        if command_is_denied(&ctx, &preview, &effective_preview)
            || executable_preview
                .as_deref()
                .is_some_and(|name| command_is_denied(&ctx, name, name))
        {
            return Err(Error::Tool(
                "Command blocked by the operator's deny list".to_string(),
            ));
        }

        // The masked operator state is closed at every rung, so this runs on the
        // argv that spawns — before the plan below picks the rung. The original
        // argv is the superset: `env VAR=… cmd` keeps its assignments, so a path
        // hidden in the wrapper's script argument is still on this line.
        if let Some(message) = masked_state_command_denial(
            &sandbox_mask_paths(&ctx.workspace),
            home_dir().as_deref(),
            &params.command,
            &params.args,
        ) {
            return Err(Error::Tool(message));
        }

        // Validate working directory early — both paths need it.
        let working_dir = validate_working_dir(
            &ctx.workspace,
            &ctx.additional_workspaces,
            crate::builtin::write_jail_lifted(&ctx),
            params.working_dir.as_deref(),
        )?;

        // Network escalation (the voxelcraft e2e failure): `npm install` sat
        // on a matched `npm` rule with `network = false`, died on DNS inside
        // the no-network sandbox, and the model had no in-tool way to ask for
        // connectivity — so it pivoted to CDN imports that hid the capability
        // gap from the operator. `network: true` is that ask: the approval
        // gate prices it under prompt/workspace, and an unwatched run never
        // widens its policy (the same invariant that keeps the unmatched-
        // command fallthrough hard-denied under Unattended).
        let wants_network = params.network;
        // Under the Full Access composition the host path already carries the
        // network, so an escalation is a no-op there and never a denial; the
        // operator's dial governs the sandboxed paths only (plan mode included
        // — it never takes the host path).
        let full_access_host = crate::builtin::effective_sandbox_mode(&ctx)
            == config::SandboxMode::FullAccess
            && !ctx.plan_mode;
        if wants_network && !full_access_host && !ctx.config.security.network_policy.enabled {
            return Err(Error::Tool(
                "network: true requested but security.network_policy.enabled = false — \
                 the operator has disabled network access for agent commands"
                    .to_string(),
            ));
        }
        let unattended_confined = matches!(
            effective_approval_policy(&ctx),
            config::ApprovalPolicy::Unattended
        ) && effective_sandbox_mode(&ctx)
            != config::SandboxMode::FullAccess;

        // Plan mode never takes the full-access host path: its contract is
        // "read-only until the plan is approved", which outranks an operator
        // full-access profile for the duration of the hold (the sandbox enforces;
        // plan state doesn't negotiate it away).
        let mut network_escalated = false;
        let mut unmatched_policy = false;
        let plan = if full_access_host {
            validate_full_access_command(effective_command)?;
            let timeout_secs = params
                .timeout_seconds
                .or_else(|| tool_config_u64(&ctx, self.name(), "timeout_seconds"))
                .unwrap_or(120)
                .clamp(1, shared::command_policy::MAX_COMMAND_TIMEOUT_SECONDS);
            ExecPlan::FullAccess { timeout_secs }
        } else {
            match ctx.command_policy.as_ref() {
                Some(policy) => {
                    // An unmatched command is not automatically a dead end:
                    // under a human-in-the-loop approval policy the operator
                    // IS the escape hatch (`gh --version`
                    // hard-failed with no floater, and the only in-app way
                    // out was the Full Access bypass). The fallthrough builds
                    // a full-access-shaped policy plan (read-write workspace,
                    // network) purely so the approval gate below has something
                    // to gate: the floater shows the exact command line, and
                    // an explicit Allow is the operator authorizing both the
                    // mutation and whatever the command needs. Under
                    // Unattended nobody is watching, so the unmatched command
                    // stays a hard denial — the policy is the only gate
                    // (benchmark/scoped runs force Unattended, which keeps
                    // this from widening their surface). Plan mode is excluded
                    // too: its read-only hold outranks everything, and the
                    // clamped mount below is computed from a matched rule.
                    let operator_on_the_hook = !ctx.plan_mode
                        && matches!(
                            effective_approval_policy(&ctx),
                            config::ApprovalPolicy::Prompt | config::ApprovalPolicy::Workspace
                        );
                    match policy.matching_rule(effective_command, effective_args) {
                        Some(rule) => {
                            if rule.workspace_access == CommandWorkspaceAccess::None {
                                return Err(Error::Tool(format!(
                                    "Command '{} {}' is blocked by policy (workspace_access = None)",
                                    params.command,
                                    params.args.join(" ")
                                )));
                            }
                            if rule.network && !ctx.config.security.network_policy.enabled {
                                return Err(Error::Tool(
                                    "Command requests network but network_policy is disabled"
                                        .to_string(),
                                ));
                            }
                            let timeout_secs = params
                                .timeout_seconds
                                .unwrap_or(rule.timeout_seconds)
                                .clamp(1, rule.timeout_seconds);
                            // Escalation against a matched rule: the model is
                            // explicitly asking for more network than the rule
                            // grants. Read-only rules never need network (their
                            // commands are inspection), and an unwatched run
                            // never widens its policy — both deny with the fix
                            // named. Anything else turns the network column on
                            // and lets the approval gate price it.
                            let escalated = wants_network && !rule.network;
                            if escalated {
                                if rule.workspace_access == CommandWorkspaceAccess::ReadOnly {
                                    return Err(Error::Tool(format!(
                                        "Command '{}' matched a read-only policy rule; \
                                         inspection commands never need network access. If the \
                                         command genuinely must fetch (package install, API \
                                         call), give it a read-write \
                                         [[security.command_policy]] rule with `network = true`.",
                                        effective_command
                                    )));
                                }
                                if unattended_confined {
                                    return Err(network_escalation_denial(
                                        effective_command,
                                        effective_args,
                                    ));
                                }
                            }
                            // Plan mode clamps the mount to read-only: a policy rule
                            // may grant read-write (test runners and their artifacts),
                            // but the plan-mode hold forces the workspace to a
                            // read-only bind so investigation commands (`ls`, `rg`,
                            // `git log`) run while writes die at the filesystem
                            // boundary. Network stays whatever the rule allows — the
                            // hold governs file effects, not connectivity (the
                            // escalation decision above already ran against the
                            // unclamped rule).
                            let workspace_access = if ctx.plan_mode
                                && rule.workspace_access == CommandWorkspaceAccess::ReadWrite
                            {
                                CommandWorkspaceAccess::ReadOnly
                            } else {
                                rule.workspace_access
                            };
                            network_escalated = escalated;
                            ExecPlan::Policy {
                                workspace_access,
                                allow_network: rule.network || escalated,
                                timeout_secs,
                            }
                        }
                        None if operator_on_the_hook => {
                            let timeout_secs = params
                                .timeout_seconds
                                .unwrap_or(120)
                                .clamp(1, shared::command_policy::MAX_COMMAND_TIMEOUT_SECONDS);
                            // Maximally-permissive plan so the approval gate
                            // below has something to gate; the operator's
                            // explicit Allow on the exact previewed command is
                            // the authorization for the write access and
                            // whatever the command needs from the network.
                            // The sandbox still bounds it. An explicit
                            // `network: true` on top only badges the floater —
                            // the plan already carries connectivity.
                            network_escalated = wants_network;
                            unmatched_policy = true;
                            ExecPlan::Policy {
                                workspace_access: CommandWorkspaceAccess::ReadWrite,
                                allow_network: true,
                                timeout_secs,
                            }
                        }
                        None => {
                            let mut message = format!(
                                "Command '{} {}' is not allowed by the task command policy. \
                                 Retrying the same command cannot succeed — the policy is fixed \
                                 for this run. Either use an allowed alternative or tell the \
                                 operator to add the command under [[security.command_policy]].",
                                effective_command,
                                effective_args.join(" ")
                            );
                            if carries_shell_script(effective_command, effective_args) {
                                message.push_str(&format!(
                                    " This call is wrapped in `{effective_command} -c`, but \
                                     policy rules match the executable directly — no shell rule \
                                     can exist, because it would allow arbitrary scripts. If \
                                     the script runs one command, call that executable with its \
                                     arguments in `args` instead (command `git`, args \
                                     [\"log\", \"--oneline\", \"-30\"], not command `sh`, args \
                                     [\"-c\", \"git log --oneline -30\"])."
                                ));
                            }
                            return Err(Error::Tool(message));
                        }
                    }
                }
                None => {
                    let mut write_roots = vec![ctx.workspace.clone()];
                    write_roots.extend(ctx.additional_workspaces.iter().cloned());
                    let access = validate_command_with_roots(
                        effective_command,
                        &ctx.workspace,
                        &working_dir,
                        &write_roots,
                        &ctx.config.security.resolved_sandbox_read_roots(),
                    )?;
                    validate_args_in_dir(
                        effective_command,
                        effective_args,
                        &ctx.workspace,
                        &ctx.additional_workspaces,
                        &ctx.config.security.resolved_sandbox_read_roots(),
                        &working_dir,
                        access,
                    )?;
                    // The static allowlist is inspection commands; network is
                    // priced through the same gate as the policy path when the
                    // model explicitly asks (and denied outright unattended).
                    let escalated = wants_network;
                    if escalated {
                        if unattended_confined {
                            return Err(network_escalation_denial(
                                effective_command,
                                effective_args,
                            ));
                        }
                        if access == CommandAccess::Pure {
                            return Err(Error::Tool(
                                "network: true is meaningless for a pure inspection command — \
                                 only commands that can reach the network accept the escalation"
                                    .to_string(),
                            ));
                        }
                        network_escalated = true;
                    }
                    ExecPlan::Allowlist {
                        access,
                        allow_network: escalated,
                    }
                }
            }
        };

        // Validate args for policy path too (traversal / null / newline guards).
        // A read-only policy still needs the workspace-read validators for
        // path sandboxing and command-specific operands. Read-write is the
        // explicit opt-out for commands whose policy grants mutation access.
        if ctx.command_policy.is_some() || matches!(plan, ExecPlan::FullAccess { .. }) {
            let access = match &plan {
                ExecPlan::Policy {
                    workspace_access: CommandWorkspaceAccess::ReadOnly,
                    ..
                } => CommandAccess::WorkspaceReadOnly,
                _ => CommandAccess::Pure,
            };
            validate_args_in_dir(
                effective_command,
                effective_args,
                &ctx.workspace,
                &ctx.additional_workspaces,
                &ctx.config.security.resolved_sandbox_read_roots(),
                &working_dir,
                access,
            )?;
        }

        // A PR is an externally visible publication. Before approval or
        // network execution, verify that its description covers the complete
        // base-to-head range. Unattended is the explicit YOLO escape hatch.
        if is_pull_request_create(effective_command, effective_args)
            && effective_approval_policy(&ctx) != config::ApprovalPolicy::Unattended
        {
            validate_pull_request_description(&working_dir, effective_args)?;
        }

        // Approval check runs after validation — no point asking for approval
        // on a command that will be rejected anyway. The preview shows the
        // original argv, so the operator approves exactly what will run.
        let mut audit_warning = if matches!(plan, ExecPlan::FullAccess { .. })
            && !matches!(
                ctx.approval_policy_override
                    .unwrap_or(ctx.config.security.approval_policy),
                config::ApprovalPolicy::Unattended
            ) {
            full_access_audit_warning(effective_command, effective_args)
        } else {
            None
        };
        // A network escalation is exactly what the floater exists to price —
        // the operator must see that Allow also opens connectivity. The named
        // warning forces the float past both the read-only exemption and any
        // prefix grant: grants cover a command's file effects, never its
        // externally visible ones. The frictionless paths are operator-authored
        // policy rules with `network = true` (no escalation, no float) or the
        // full-access profile.
        if network_escalated {
            audit_warning = audit_warning.or(Some("grants network access"));
        }
        if unmatched_policy {
            audit_warning = audit_warning.or(Some("command is outside the command policy"));
        }
        // A read-only policy rule (including the plan-mode clamp of a
        // read-write rule) is approval-exempt — see the gate's comment.
        let policy_read_only = matches!(
            &plan,
            ExecPlan::Policy {
                workspace_access: CommandWorkspaceAccess::ReadOnly,
                ..
            }
        );
        // The raw arguments ride the approval so the desktop floater can badge
        // the network request (file-write approvals already carry their
        // payload for the same reason).
        let approval_arguments = if network_escalated {
            serde_json::to_string(&params).ok()
        } else {
            None
        };
        enforce_execution_approval(
            &ctx,
            self.name(),
            &preview,
            audit_warning,
            policy_read_only,
            approval_arguments,
        )
        .await?;

        // Commit attribution: the managed prepare-commit-msg hook must match
        // the configured mode before a `git commit` spawns. Same narrow
        // trigger as the land gate (the executable's first argument), judged
        // on the effective command so an `env`-wrapped commit is covered.
        // Best-effort — an install failure is logged, never a tool failure.
        if effective_command == "git"
            && effective_args.first().map(String::as_str) == Some("commit")
        {
            crate::builtin::commit_attribution::ensure_commit_attribution_hook(
                &working_dir,
                ctx.config.agent.loop_config.commit_attribution,
            );
        }

        // Background launch: admission above is byte-identical to foreground
        // by construction — the same policy classification, approval float,
        // and network escalation priced this call, and the spawn happens
        // only after the grant. With `background: true` the deadline changes
        // meaning from wait-at to kill-at: the child outlives this tool
        // call, streams to its spool file, and the model collects it later.
        if params.background {
            return launch_background_job(&ctx, params, plan, working_dir, network_escalated).await;
        }

        let timeout_duration = match &plan {
            ExecPlan::Policy { timeout_secs, .. } => Duration::from_secs(*timeout_secs),
            ExecPlan::FullAccess { timeout_secs } => Duration::from_secs(*timeout_secs),
            ExecPlan::Allowlist { .. } => {
                let secs = params
                    .timeout_seconds
                    .or_else(|| tool_config_u64(&ctx, self.name(), "timeout_seconds"))
                    .unwrap_or(30)
                    .clamp(1, 120);
                Duration::from_secs(secs)
            }
        };
        let timeout_secs = timeout_duration.as_secs();

        // Report and classify by the command that actually runs, so an
        // `env`-wrapped `git commit` still yields its commit summary. The
        // spawn keeps the original argv (the trampoline carries the model's
        // variable assignments to the child).
        let command_name = effective_command.to_string();
        let args = params.args.clone();
        let args_for_recovery = args.clone();
        let command_path = resolve_command_path_from(
            &crate::builtin::configured_extra_path_dirs(&ctx),
            &params.command,
            &working_dir,
        )?;
        deny_masked_executable(&ctx.workspace, &command_path)?;
        let git_cwd = (command_name == "git").then(|| working_dir.clone());
        let ctx_for_exec = ctx.clone();
        let started_at = std::time::Instant::now();

        // The deadline is enforced inside the guarded/host runner (which
        // kills and reaps the child's process group before returning), not by
        // a tokio timeout around this spawn_blocking call — detaching the
        // blocking task on timeout leaked the child, its pipes, and the
        // sandbox-execution lock.
        let outcome: TimedCommandResult = spawn_blocking(move || -> Result<TimedCommandResult> {
            match plan {
                ExecPlan::Policy {
                    workspace_access,
                    allow_network,
                    ..
                } => {
                    let mapped = policy_workspace_access(workspace_access);
                    execute_guarded_command_timed(
                        &ctx_for_exec,
                        &command_path,
                        &args,
                        &working_dir,
                        GuardedExecOptions {
                            workspace_access: mapped,
                            allow_network,
                            extra_path_dirs: crate::builtin::configured_extra_path_dirs(
                                &ctx_for_exec,
                            ),
                            ..GuardedExecOptions::default()
                        },
                        timeout_duration,
                    )
                }
                ExecPlan::FullAccess { .. } => {
                    let scratch = TempDirBuilder::new()
                        .prefix("oxagent-full-access-")
                        .tempdir()?;
                    execute_host_command_timed(
                        &command_path,
                        &args,
                        &working_dir,
                        scratch.path(),
                        &[],
                        true,
                        &crate::builtin::configured_extra_path_dirs(&ctx_for_exec),
                        &crate::builtin::configured_extra_child_env(&ctx_for_exec),
                        timeout_duration,
                    )
                }
                ExecPlan::Allowlist {
                    access,
                    allow_network,
                } => {
                    if access == CommandAccess::Pure {
                        let scratch = TempDirBuilder::new().prefix("oxagent-exec-").tempdir()?;
                        execute_host_command_timed(
                            &command_path,
                            &args,
                            &working_dir,
                            scratch.path(),
                            &[],
                            false,
                            &[],
                            &crate::builtin::configured_extra_child_env(&ctx_for_exec),
                            timeout_duration,
                        )
                    } else {
                        // Plan mode clamps the rung the same way it clamps a
                        // matched read-write rule: the hold governs file
                        // effects, and an admitted path command is the one
                        // allowlist shape that would otherwise carry a
                        // writable workspace into an unapproved plan.
                        let workspace_access =
                            guarded_workspace_access(access, ctx_for_exec.plan_mode);
                        execute_guarded_command_timed(
                            &ctx_for_exec,
                            &command_path,
                            &args,
                            &working_dir,
                            GuardedExecOptions {
                                workspace_access,
                                allow_network,
                                extra_path_dirs: crate::builtin::configured_extra_path_dirs(
                                    &ctx_for_exec,
                                ),
                                ..GuardedExecOptions::default()
                            },
                            timeout_duration,
                        )
                    }
                }
            }
        })
        .await
        .map_err(|e| Error::Tool(format!("Task join error: {}", e)))??;

        let output = match outcome {
            TimedCommandResult::Completed { output, .. } => output,
            TimedCommandResult::TimedOut => {
                return Err(Error::Tool(format!(
                    "Command '{}' timed out after {}s",
                    command_name, timeout_secs
                )));
            }
        };

        let exit_code = command_exit_code(&output);
        // Plan-mode write-denial guidance — denials are result facts:
        // a failed command whose output carries a sandbox-denial
        // signature gets one appended line telling the model *why* the
        // filesystem refused — the plan-mode read-only mount — and what to do
        // (present the plan; writes unlock after approval). Conservative
        // classification: only consulted for failed commands, and the line is
        // advisory — the command's own error stays untouched.
        let mut output = output;
        if let Some(cwd) = git_cwd.filter(|_| exit_code.is_some()) {
            let hint = if output.contains("not a git repository") {
                "; set working_dir to the intended repository"
            } else {
                ""
            };
            let cwd_display = crate::builtin::clean_display_path(&cwd);
            output = format!("[git working_dir: {cwd_display}{hint}]\n{output}");
        }
        if ctx.plan_mode && exit_code.is_some() && crate::builtin::is_sandbox_denial(&output) {
            output.push_str(
                "\n\n[plan mode] the filesystem is mounted read-only until the \
                plan is approved — the command was denied a file/system write. Finish \
                investigating and present your plan as your final answer; writes unlock \
                after approval.",
            );
        }
        let recovery_hint = cargo_recovery_hint(&command_name, &args_for_recovery, &output)
            .or_else(|| exec_shape_recovery_hint(&command_name, &args_for_recovery, &output))
            // A command that already ran with network and still failed on DNS
            // is a real outage, not the sandbox — the hint would misdirect.
            .or_else(|| {
                if network_escalated {
                    None
                } else {
                    network_denial_hint(&output)
                }
            });
        let error = exit_code.map(|code| {
            let mut message = format!("Command '{}' exited with code {}", command_name, code);
            if let Some(hint) = recovery_hint {
                message.push_str(". ");
                message.push_str(&hint);
            }
            message
        });
        // Structured exit evidence: a silent success (`node --check`, a probe
        // that prints nothing) otherwise persists an empty output row the
        // transcript renders as nothing at all. `command_exit_code` returns
        // None only when the guarded output carries no failure marker.
        let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut data = serde_json::json!({
            "exit_code": exit_code.unwrap_or(0),
            "success": exit_code.is_none(),
            "duration_ms": duration_ms,
        });
        if network_escalated {
            data["network_escalated"] = serde_json::json!(true);
        }
        // Commit evidence: a successful `git commit` stamps the
        // landing (sha + subject) into the structured data so the runner can
        // surface it beside files_changed, the same way patch tools stamp
        // changed_paths.
        if exit_code.is_none()
            && command_name == "git"
            && args_for_recovery.first().map(String::as_str) == Some("commit")
        {
            if let Some((sha, subject)) = parse_commit_summary(&output) {
                data["commit"] = serde_json::json!({ "sha": sha, "subject": subject });
            }
        }

        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error,
            data: Some(data),
        })
    }
}

/// The `process_exec { background: true }` launch path. Spawns the same
/// sandboxed shapes the foreground path builds, registers the child in the
/// session's job registry (watcher enforces the kill-at deadline), and
/// returns the self-describing launch text in milliseconds — the spool-file
/// dialect matches the truncation marker, so a `read` of the named path is
/// served at the raised spool cap.
async fn launch_background_job(
    ctx: &ToolContext,
    params: ExecParams,
    plan: ExecPlan,
    working_dir: std::path::PathBuf,
    network_escalated: bool,
) -> Result<ToolResult> {
    let loop_config = &ctx.config.agent.loop_config;
    if !loop_config.background_jobs {
        return Err(Error::Tool(
            "Background jobs are disabled (`[agent.loop] background_jobs = false`; scored \
             runs force this off). Run the command in the foreground instead."
                .to_string(),
        ));
    }
    let Some(registry) = ctx.process_jobs.clone() else {
        return Err(Error::Tool(
            "Background jobs are not available in this session (no job registry is wired)."
                .to_string(),
        ));
    };
    // Per-call kill-at clamped into the configured range; the foreground
    // 600 s ceiling does not apply to the spawned process — only to the
    // launch call itself, which returns immediately.
    let kill_after_secs = params
        .timeout_seconds
        .unwrap_or(loop_config.background_job_timeout_seconds)
        .clamp(1, loop_config.background_job_timeout_seconds);

    let job_id = crate::new_job_id();
    let spool_abs = ctx
        .workspace
        .join(".oxagent")
        .join("spool")
        .join(&ctx.session_id)
        .join(format!("{job_id}.txt"));
    let spool_rel = format!(".oxagent/spool/{}/{}.txt", ctx.session_id, job_id);
    std::fs::create_dir_all(spool_abs.parent().unwrap_or(&ctx.workspace)).map_err(|error| {
        Error::Tool(format!(
            "Failed to create background job spool dir: {error}"
        ))
    })?;
    // The child inherits this handle as stdout/stderr. Windows `append(true)`
    // opens without `FILE_WRITE_DATA`, which denies the end-of-file seek an
    // MSYS2/CRT writer performs on stdout, so use plain write access with a
    // shared cursor (fresh per-job file, duplicated handle for both streams).
    let spool_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&spool_abs)
        .map_err(|error| Error::Tool(format!("Failed to open background job spool: {error}")))?;

    let command_path = resolve_command_path_from(
        &crate::builtin::configured_extra_path_dirs(ctx),
        &params.command,
        &working_dir,
    )?;
    deny_masked_executable(&ctx.workspace, &command_path)?;
    let display = command_preview(&params.command, &params.args);

    // The spawn runs the same sandboxed shapes as the foreground path,
    // wrapped in spawn_blocking like it (the EMFILE settle inside the spawn
    // can wait 250 ms).
    let ctx_for_spawn = ctx.clone();
    let spawn_command_path = command_path.clone();
    let spawn_args = params.args.clone();
    let spawn_working_dir = working_dir.clone();
    let spawn_spool = spool_file
        .try_clone()
        .map_err(|error| Error::Tool(format!("Failed to share the job spool handle: {error}")))?;
    let spawned = {
        let spawned = spawn_blocking(move || -> Result<crate::builtin::DetachedSpawn> {
            match plan {
                ExecPlan::Policy {
                    workspace_access,
                    allow_network,
                    ..
                } => {
                    let mapped = policy_workspace_access(workspace_access);
                    crate::builtin::spawn_guarded_command_detached(
                        &ctx_for_spawn,
                        &spawn_command_path,
                        &spawn_args,
                        &spawn_working_dir,
                        crate::builtin::GuardedExecOptions {
                            workspace_access: mapped,
                            allow_network,
                            extra_path_dirs: crate::builtin::configured_extra_path_dirs(
                                &ctx_for_spawn,
                            ),
                            ..crate::builtin::GuardedExecOptions::default()
                        },
                        &spawn_spool,
                    )
                }
                ExecPlan::FullAccess { .. } => crate::builtin::spawn_host_command_detached(
                    &spawn_command_path,
                    &spawn_args,
                    &spawn_working_dir,
                    "oxagent-full-access-",
                    true,
                    &crate::builtin::configured_extra_path_dirs(&ctx_for_spawn),
                    &crate::builtin::configured_extra_child_env(&ctx_for_spawn),
                    &spawn_spool,
                ),
                ExecPlan::Allowlist {
                    access,
                    allow_network,
                } => {
                    if access == CommandAccess::Pure {
                        crate::builtin::spawn_host_command_detached(
                            &spawn_command_path,
                            &spawn_args,
                            &spawn_working_dir,
                            "oxagent-exec-",
                            false,
                            &[],
                            &[],
                            &spawn_spool,
                        )
                    } else {
                        let workspace_access =
                            guarded_workspace_access(access, ctx_for_spawn.plan_mode);
                        crate::builtin::spawn_guarded_command_detached(
                            &ctx_for_spawn,
                            &spawn_command_path,
                            &spawn_args,
                            &spawn_working_dir,
                            crate::builtin::GuardedExecOptions {
                                workspace_access,
                                allow_network,
                                extra_path_dirs: crate::builtin::configured_extra_path_dirs(
                                    &ctx_for_spawn,
                                ),
                                ..crate::builtin::GuardedExecOptions::default()
                            },
                            &spawn_spool,
                        )
                    }
                }
            }
        })
        .await
        .map_err(|e| Error::Tool(format!("Task join error: {e}")))??;
        spawned
    };

    let argv_summary = {
        let mut summary = command_preview(&params.command, &params.args);
        let max = 120;
        if summary.chars().count() > max {
            let end = summary.floor_char_boundary(max);
            summary.truncate(end);
            summary.push('…');
        }
        summary
    };
    let record = crate::ProcessJobRecord {
        id: job_id.clone(),
        session_id: ctx.session_id.clone(),
        run_id: ctx.run_id.clone(),
        command: params.command.clone(),
        argv_summary,
        process_group_id: None,
        spool_path: spool_rel.clone(),
        spawned_at: chrono::Utc::now(),
        kill_at: chrono::Utc::now()
            + chrono::Duration::seconds(i64::try_from(kill_after_secs).unwrap_or(1)),
        state: crate::ProcessJobState::Running,
        finished_at: None,
    };
    let kill_instant = std::time::Instant::now() + Duration::from_secs(kill_after_secs);
    registry.register(
        record,
        loop_config.background_job_cap,
        spawned.child,
        spawned.scratch,
        kill_instant,
    )?;
    tracing::info!(
        session = %ctx.session_id,
        job = %job_id,
        command = %params.command,
        kill_after_secs,
        "background job started"
    );

    let output = format!(
        "Background job {job_id} started: {display}\n\
         Output streams to: {spool_rel} (read it any time)\n\
         Poll with process_control {{action: \"status\"|\"wait\", job_id: \"{job_id}\"}}; \
         stop with {{action: \"kill\"}}.\n\
         A completion notice arrives at the next turn boundary."
    );
    let mut data = serde_json::json!({
        "background_job_id": job_id,
        "spool_path": spool_rel,
        "kill_after_seconds": kill_after_secs,
        "success": true,
    });
    if network_escalated {
        data["network_escalated"] = serde_json::json!(true);
    }
    Ok(ToolResult {
        tool_name: "process_exec".to_string(),
        output,
        error: None,
        data: Some(data),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        blocked_pattern_error, cargo_recovery_hint, command_exit_code, exec_shape_recovery_hint,
        full_access_audit_warning, masked_path_spellings, masked_state_command_denial,
        network_denial_hint, normalize_exec_params, parse_commit_summary, read_only_invocation,
        traversal_error, validate_command, validate_pr_description_text,
        validate_pull_request_description, validate_working_dir_with_masks, validate_xcrun_args,
        CommandAccess, ExecParams,
    };

    /// The live shape: a credential-store path carried inside a script body,
    /// where no operand check can ever see it.
    #[test]
    #[cfg(unix)]
    fn masked_command_denial_catches_a_path_hidden_in_a_script_body() {
        let home = std::path::PathBuf::from("/Users/operator");
        let masks = vec![home.join(".oxagent")];
        let message = masked_state_command_denial(
            &masks,
            Some(&home),
            "python3",
            &[
                "-c".to_string(),
                "import json;print(json.load(open('/Users/operator/.oxagent/memory.db')))"
                    .to_string(),
            ],
        )
        .expect("a masked path inside a script body is denied");
        assert!(
            message.contains("is masked (operator credentials/state)"),
            "the denial keeps the shared dialect: {message}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn masked_command_denial_catches_home_and_env_spellings() {
        let home = std::path::PathBuf::from("/Users/operator");
        let masks = vec![home.join(".oxagent")];
        for spelling in [
            "/Users/operator/.oxagent/secrets.json",
            "~/.oxagent/secrets.json",
            "$HOME/.oxagent/secrets.json",
            "${HOME}/.oxagent/secrets.json",
        ] {
            assert!(
                masked_state_command_denial(
                    &masks,
                    Some(&home),
                    "sh",
                    &["-c".to_string(), format!("cat {spelling}")],
                )
                .is_some(),
                "{spelling} must be denied"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn masked_command_denial_folds_case_like_the_default_macos_filesystem() {
        let home = std::path::PathBuf::from("/Users/operator");
        let masks = vec![home.join(".oxagent")];
        assert!(
            masked_state_command_denial(
                &masks,
                Some(&home),
                "cat",
                &["/users/OPERATOR/.OxAgent/secrets.json".to_string()],
            )
            .is_some(),
            "a case-folded spelling addresses the same file"
        );
    }

    /// The config dir carries a space, so its home-relative tail is what a
    /// shell composing `$HOME` + "/Library/…" leaves on the command line.
    #[test]
    fn masked_command_denial_catches_the_config_dir_by_its_tail() {
        let home = std::path::PathBuf::from("/Users/operator");
        let masks = vec![home.join("Library/Application Support/oxagent")];
        assert!(
            masked_state_command_denial(
                &masks,
                Some(&home),
                "python3",
                &[
                    "-c".to_string(),
                    "open('Library/Application Support/oxagent/secrets.json')".to_string(),
                ],
            )
            .is_some(),
            "the multi-segment tail is denied"
        );
    }

    /// The single-segment tail (`.oxagent`) is also the workspace artifact dir,
    /// so it stays out of the spelling set and ordinary commands keep working.
    #[test]
    fn masked_command_denial_leaves_workspace_artifacts_and_plain_commands_alone() {
        let home = std::path::PathBuf::from("/Users/operator");
        let masks = vec![home.join(".oxagent")];
        let spellings = masked_path_spellings(&masks, Some(&home));
        assert!(
            !spellings.iter().any(|s| s == ".oxagent"),
            "a bare single-segment tail would deny every workspace command: {spellings:?}"
        );
        assert_eq!(
            masked_state_command_denial(
                &masks,
                Some(&home),
                "git",
                &[
                    "worktree".to_string(),
                    "add".to_string(),
                    ".oxagent/worktrees/w".to_string(),
                ],
            ),
            None,
            "workspace-relative artifacts are not masked state"
        );
        assert_eq!(
            masked_state_command_denial(&masks, Some(&home), "cargo", &["test".to_string()]),
            None,
            "an unremarkable command is untouched"
        );
    }

    #[test]
    fn masked_working_dir_is_denied_when_full_access_lifts_containment() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let mask = dir.path().join("operator-state");
        std::fs::create_dir_all(&mask).unwrap();
        std::fs::write(mask.join("secrets.json"), "{}").unwrap();
        let masks = vec![mask.canonicalize().unwrap()];

        let error = validate_working_dir_with_masks(&workspace, &[], true, Some(&mask), &masks)
            .unwrap_err();
        assert!(
            error.to_string().contains("masked"),
            "a masked cwd turns every later argument relative: {error}"
        );

        let accepted =
            validate_working_dir_with_masks(&workspace, &[], true, Some(&workspace), &masks)
                .unwrap();
        assert_eq!(accepted, workspace);
    }

    #[test]
    fn xcrun_static_gate_admits_the_probe_and_inspection_surface() {
        // SDK/tool probes.
        for args in [
            vec!["--version"],
            vec!["--find", "swiftc"],
            vec!["--show-sdk-path"],
            vec!["--show-sdk-version"],
            vec!["--sdk", "iphonesimulator", "--show-sdk-path"],
            vec!["--sdk", "macosx", "--show-sdk-version"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            validate_xcrun_args(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
        // Pure simulator inspection.
        for args in [
            vec!["simctl", "list"],
            vec!["simctl", "list", "devices", "available"],
            vec!["simctl", "status", "booted"],
            vec!["simctl", "get_app_container", "booted", "com.example.app"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            validate_xcrun_args(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
        // The static classification is read-only.
        assert_eq!(
            validate_command("xcrun").unwrap(),
            CommandAccess::WorkspaceReadOnly
        );
    }

    #[test]
    fn xcrun_static_gate_rejects_execution_and_mutation() {
        // `--sdk` must not be an open door to running toolchain binaries.
        let err = validate_xcrun_args(&[
            "--sdk".to_string(),
            "iphonesimulator".to_string(),
            "swiftc".to_string(),
            "-typecheck".to_string(),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("probe"), "{err}");

        // Simulator lifecycle / capture / spawn mutate or execute.
        for args in [
            vec!["simctl", "boot", "booted"],
            vec!["simctl", "io", "booted", "screenshot", "shot.png"],
            vec!["simctl", "spawn", "booted", "log", "show"],
            vec!["simctl", "install", "booted", "App.app"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            let err = validate_xcrun_args(&args).unwrap_err().to_string();
            assert!(err.contains("read-only set"), "{args:?}: {err}");
        }

        // Executing a toolchain binary steers to the policy layer.
        let err = validate_xcrun_args(&["swiftc".to_string(), "-typecheck".to_string()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("command policy"), "{err}");

        // Bare xcrun names the read-only surface instead of a cryptic argv error.
        let err = validate_xcrun_args(&[]).unwrap_err().to_string();
        assert!(err.contains("simctl list"), "{err}");
    }

    #[test]
    fn network_denial_names_the_escalation_once_on_dns_signatures() {
        let hint = network_denial_hint(
            "npm ERR! code ENOTFOUND\nnpm ERR! syscall getaddrinfo\nnpm ERR! network request failed\nExit code: 1",
        )
        .expect("npm DNS failure needs the escalation hint");
        assert!(hint.contains("network: true"), "{hint}");
        assert!(hint.contains("retry ONCE"), "{hint}");
        assert!(hint.contains("CDN"), "{hint}");

        let hint =
            network_denial_hint("curl: (6) Could not resolve host: example.com\nExit code: 6")
                .expect("curl DNS failure needs the escalation hint");
        assert!(hint.contains("network: true"), "{hint}");

        // Ordinary failures stay hint-free.
        assert!(network_denial_hint("panic: something else\nExit code: 101").is_none());
        assert!(network_denial_hint("all tests passed\n").is_none());
    }

    #[test]
    fn sandbox_socket_denials_name_the_escalation() {
        // The exact post_generator failure: a loopback HTTP check under the
        // no-network Seatbelt profile — EPERM on connect, no DNS signature.
        let urllib = "Traceback (most recent call last):\n  File \"<string>\", line 1, in \
                      <module>\nPermissionError: [Errno 1] Operation not permitted\n\nDuring \
                      handling of the above exception, another exception occurred:\n\
                      urllib.error.URLError: <urlopen error [Errno 1] Operation not permitted>\n\
                      Exit code: 1";
        let hint = network_denial_hint(urllib)
            .expect("sandboxed loopback fetch needs the escalation hint");
        assert!(hint.contains("network: true"), "{hint}");
        assert!(
            hint.contains("loopback/localhost"),
            "the hint must cover port probes, not only installs: {hint}"
        );

        // Bind probes (python and Go shapes) and node listeners deny too.
        assert!(network_denial_hint("OSError: [Errno 48] Address already in use").is_none());
        let bind = "Traceback (most recent call last):\n  File \"socket.py\", line 223, in \
                    __init__\nPermissionError: [Errno 1] Operation not permitted\nExit code: 1";
        assert!(
            network_denial_hint(bind).is_some(),
            "socket bind EPERM hints"
        );
        assert!(
            network_denial_hint("Error: listen EPERM 0.0.0.0:3000\nExit code: 1").is_some(),
            "node listener EPERM hints"
        );

        // A filesystem EPERM without any socket vocabulary must NOT get the
        // network hint — the retry cannot fix a write denial.
        assert!(network_denial_hint(
            "touch: /usr/local/thing: Operation not permitted\nExit code: 1"
        )
        .is_none());
    }

    #[test]
    fn parse_commit_summary_reads_the_branch_line() {
        let (sha, subject) = parse_commit_summary(
            "[main 1a2b3c4] Add demo change\n 1 file changed, 1 insertion(+)\n",
        )
        .expect("plain commit line parses");
        assert_eq!(sha, "1a2b3c4");
        assert_eq!(subject, "Add demo change");

        let (sha, subject) = parse_commit_summary("[main (root-commit) deadbeef] base\n")
            .expect("root-commit parses");
        assert_eq!(sha, "deadbeef");
        assert_eq!(subject, "base");

        let (sha, subject) =
            parse_commit_summary("[(HEAD detached at abc1234) def5678] work on detached head\n")
                .expect("detached-head decoration parses");
        assert_eq!(sha, "def5678");
        assert_eq!(subject, "work on detached head");
    }

    #[test]
    fn parse_commit_summary_rejects_non_commit_output() {
        // A failed commit has no landing to surface.
        assert!(parse_commit_summary("nothing to commit, working tree clean\n").is_none());
        assert!(parse_commit_summary("On branch main\nnothing to commit\n").is_none());
        assert!(parse_commit_summary("").is_none());
    }

    #[test]
    fn exec_shape_misuse_gets_one_contract_hint() {
        // `bash cat .gitignore` (whole line in `command` or the
        // program name in args) fails with bash interpreting a binary as a
        // script. The result must teach the argument contract, not just echo
        // the exit code.
        let hint = exec_shape_recovery_hint(
            "bash",
            &["cat".to_string(), ".gitignore".to_string()],
            "/bin/cat: /bin/cat: cannot execute binary file\nExit code: 126",
        )
        .expect("binary-as-script failure needs a shape hint");
        assert!(hint.contains("argument-shape"), "{hint}");
        assert!(hint.contains("-c"), "{hint}");

        // `node check f.mjs` — node resolves the first arg as a module.
        let hint = exec_shape_recovery_hint(
            "node",
            &["check".to_string(), "scratch/test-attack.mjs".to_string()],
            "Cannot find module '/w/check'\nExit code: 1",
        )
        .expect("module-not-found on an interpreter needs a shape hint");
        assert!(hint.contains("--check"), "{hint}");

        // A real failure keeps its plain error (no signature, no hint).
        assert!(exec_shape_recovery_hint(
            "node",
            &["server.js".to_string()],
            "Error: listen EADDRINUSE\nExit code: 1"
        )
        .is_none());
        // A non-interpreter command never hints.
        assert!(exec_shape_recovery_hint(
            "cat",
            &["/bin/ls".to_string()],
            "cannot execute binary file\nExit code: 126"
        )
        .is_none());
    }

    #[test]
    fn blocked_pattern_rejection_names_the_fix() {
        // The benches_ thread's stale-binary false positive read as an
        // opaque wall; the message must say what to do instead (rewrite the
        // argument) and that retrying verbatim is hopeless. Newline payloads
        // additionally name the two-call script-file escape — `write` then
        // exec — with the conventional probe location, so the retry is
        // exact.
        let error = blocked_pattern_error(2, "\n");
        let message = error.to_string();
        assert!(message.contains("Argument 2"), "{message}");
        assert!(message.contains("Rewrite the argument"), "{message}");
        assert!(
            message.contains("retrying the same arguments cannot succeed"),
            "{message}"
        );
        assert!(message.contains("`write`"), "{message}");
        assert!(message.contains("docs/scratch/harnesses/"), "{message}");
        assert!(message.contains("process_exec"), "{message}");
        assert!(message.contains("`read`"), "{message}");
        // Live read-back of the exact model-visible rejection (--nocapture).
        println!("BLOCKED-PATTERN REJECTION (newline): {message}");
    }

    #[test]
    fn null_byte_rejection_keeps_the_generic_guidance() {
        // The generic branch serves the patterns left in the list — here a
        // null byte: the fix (rewrite) plus the sanctioned read tools. The
        // script-file escape belongs to the newline class only.
        let error = blocked_pattern_error(4, "\0");
        let message = error.to_string();
        assert!(message.contains("Argument 4"), "{message}");
        assert!(message.contains("null bytes and newlines"), "{message}");
        assert!(message.contains("summarize_paths"), "{message}");
        assert!(!message.contains("docs/scratch/harnesses"), "{message}");
    }

    #[test]
    fn traversal_rejection_names_the_resolved_location() {
        // The traversal verdict is a location, so the refusal carries the
        // location it resolved to and the roots that would have accepted it.
        // A refusal that only says "traversal" reads as "a parent segment is
        // forbidden" and pushes the caller into copying the file it wanted.
        let message = traversal_error(
            2,
            "../outside/notes.md",
            std::path::Path::new("/work/outside/notes.md"),
            std::path::Path::new("/work/workspace"),
        )
        .to_string();
        assert!(message.contains("Argument 2"), "{message}");
        assert!(message.contains("/work/outside/notes.md"), "{message}");
        assert!(message.contains("/work/workspace"), "{message}");
        assert!(message.contains("sandbox_read_roots"), "{message}");
        // Live read-back of the exact model-visible rejection (--nocapture).
        println!("BLOCKED-PATTERN REJECTION (traversal): {message}");
    }

    #[test]
    fn command_exit_code_classifies_nonzero_process_output() {
        assert_eq!(command_exit_code("diagnostic\nExit code: 101"), Some(101));
        assert_eq!(command_exit_code("success\n"), None);
    }

    #[test]
    fn cargo_network_failure_gets_one_actionable_recovery_hint() {
        let output =
            "Updating crates.io index\nCould not resolve host: index.crates.io\nExit code: 101";
        let hint = cargo_recovery_hint(
            "cargo",
            &["test".to_string(), "--all-features".to_string()],
            output,
        )
        .expect("Cargo network failures need a recovery hint");
        assert!(hint.contains("cargo test ... --offline"));
        assert!(hint.contains("stop and report"));
    }

    #[test]
    fn cargo_offline_cache_failure_gets_a_stop_hint() {
        let output = "error: no matching package named `serde_core` found\nhelp: offline mode\nExit code: 101";
        let hint = cargo_recovery_hint(
            "cargo",
            &["test".to_string(), "--offline".to_string()],
            output,
        )
        .expect("offline cache failures need a stop hint");
        assert!(hint.contains("serde_core") || hint.contains("missing from the local cache"));
        assert!(hint.contains("do not retry variants"));
    }

    #[test]
    fn cargo_audit_findings_are_a_result_not_a_network_failure() {
        // `cargo audit` refreshes the index it just reached, then exits 1
        // because an advisory matched. Reading that exit as a transport
        // failure tells the model crates.io is unreachable and steers it to
        // `--offline`, which cannot resolve what the audit had already
        // fetched — a working run reported as an environment limitation.
        let output = "\
Fetching advisory database from `https://github.com/RustSec/advisory-db.git`
Loaded 1597 security advisories (from /Users/dev/.cargo/advisory-db)
Updating crates.io index
Scanning Cargo.lock for vulnerabilities (366 crate dependencies)
error: 1 vulnerability found!
Exit code: 1";
        assert_eq!(
            cargo_recovery_hint("cargo", &["audit".to_string()], output),
            None
        );
    }

    #[test]
    fn cargo_download_failure_still_asks_for_one_offline_retry() {
        // The removal above must not silence the real thing: a download that
        // never landed is still a network failure worth one offline retry.
        let output = "error: failed to download `crossbeam-epoch v0.9.18`\n\n\
Caused by:\n  [6] Couldn't resolve host name (Could not resolve host: static.crates.io)\n\
Exit code: 101";
        let hint = cargo_recovery_hint("cargo", &["build".to_string()], output)
            .expect("download failures need a recovery hint");
        assert!(hint.contains("cargo build ... --offline"), "{hint}");
    }

    #[test]
    fn full_access_audit_flags_destructive_and_external_actions() {
        assert!(full_access_audit_warning("rm", &["-rf".to_string()]).is_some());
        assert!(
            full_access_audit_warning("git", &["push".to_string(), "--force".to_string()])
                .is_some()
        );
        assert!(
            full_access_audit_warning("gh", &["pr".to_string(), "merge".to_string()]).is_some()
        );
        assert!(full_access_audit_warning("git", &["push".to_string()]).is_none());
    }

    #[test]
    fn normalize_exec_params_removes_a_duplicated_executable() {
        let mut params = ExecParams {
            command: "find".to_string(),
            args: vec!["find".to_string(), "target/debug".to_string()],
            timeout_seconds: None,
            working_dir: None,
            network: false,
            background: false,
        };
        normalize_exec_params(&mut params);
        assert_eq!(params.command, "find");
        assert_eq!(params.args, ["target/debug"]);
    }

    #[test]
    fn pr_description_gate_rejects_a_latest_commit_only_summary() {
        let error = validate_pr_description_text(
            "Adds the --only CRATE filter to deploy_all_pedals.sh.",
            &[
                "crates/bassforge/src/lib.rs".to_string(),
                "crates/choirgrain/src/lib.rs".to_string(),
                "scripts/deploy_all_pedals.sh".to_string(),
            ],
            &[
                "Set pedal master defaults to 0 dB".to_string(),
                "deploy_all_pedals.sh: add --only filter".to_string(),
            ],
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("base-to-head"));
        assert!(error.contains("Summary"));
        assert!(error.contains("bassforge"));
        assert!(error.contains("choirgrain"));
    }

    #[test]
    fn pr_description_gate_accepts_structured_complete_summary() {
        validate_pr_description_text(
            "## Summary\n\nAlign pedal defaults and deployment filtering.\n\n## Changes\n\n- bassforge and choirgrain now use zero dB master defaults.\n- deploy_all_pedals adds the repeatable --only filter and keeps bundle/install behavior aligned.\n\n## Testing\n\n- cargo test -p bassforge -p choirgrain\n- Shell behavior reviewed for list and dry-run paths.",
            &[
                "crates/bassforge/src/lib.rs".to_string(),
                "crates/choirgrain/src/lib.rs".to_string(),
                "scripts/deploy_all_pedals.sh".to_string(),
            ],
            &[
                "Set pedal master defaults to 0 dB".to_string(),
                "deploy_all_pedals.sh: add --only filter".to_string(),
            ],
        )
        .expect("complete PR descriptions should pass the quality gate");
    }

    #[test]
    fn pr_description_gate_reads_the_complete_local_git_range() {
        let repo = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };

        run_git(&["init", "-b", "master"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "OxAgent Test"]);
        std::fs::create_dir_all(repo.path().join("crates/demo/src")).unwrap();
        std::fs::write(
            repo.path().join("crates/demo/src/lib.rs"),
            "pub fn demo() {}\n",
        )
        .unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "base"]);
        run_git(&["checkout", "-b", "feature"]);
        std::fs::write(
            repo.path().join("crates/demo/src/lib.rs"),
            "pub fn demo() { println!(\"changed\"); }\n",
        )
        .unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "Add demo change"]);

        let args = vec![
            "pr".to_string(),
            "create".to_string(),
            "--base".to_string(),
            "master".to_string(),
            "--body".to_string(),
            "## Summary\n\nUpdate demo behavior.\n\n## Changes\n\n- demo now prints the changed value.\n\n## Testing\n\n- cargo test -p demo".to_string(),
        ];
        validate_pull_request_description(repo.path(), &args)
            .expect("the preflight should inspect and accept the complete range");
    }

    #[test]
    fn output_capable_commands_stay_serial() {
        for (command, args) in [
            ("sort", vec!["-o", "out"]),
            ("sort", vec!["-roout"]),
            ("tree", vec!["-o", "out"]),
            ("find", vec![".", "-fprint", "out"]),
            ("file", vec!["-C"]),
            ("uniq", vec!["input", "out"]),
            ("git", vec!["diff", "--output=out"]),
            ("date", vec!["-s", "now"]),
        ] {
            assert!(
                !read_only_invocation(&serde_json::json!({"command":command,"args":args})),
                "{command} {args:?}"
            );
        }
    }

    #[test]
    fn read_only_invocations_are_parallel_safe_and_writes_stay_serial() {
        let safe = |params: serde_json::Value| read_only_invocation(&params);
        assert!(safe(
            serde_json::json!({"command": "cat", "args": ["Cargo.toml"]})
        ));
        assert!(safe(
            serde_json::json!({"command": "git status", "args": []})
        ));
        assert!(safe(
            serde_json::json!({"command": "git", "args": ["worktree", "list"]})
        ));
        assert!(safe(
            serde_json::json!({"command": "env", "args": ["FOO=1", "cat", "Cargo.toml"]})
        ));
        assert!(safe(serde_json::json!({"command": "echo", "args": ["hi"]})));
        assert!(!safe(
            serde_json::json!({"command": "git", "args": ["commit", "-m", "x"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "git", "args": ["-c", "core.fsmonitor=x", "status"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "python3", "args": ["-c", "print(1)"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "sqlite3", "args": ["db.sqlite", "select 1"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "find", "args": [".", "-delete"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "grep", "args": ["-f", "patterns", "x"]})
        ));
        assert!(!safe(
            serde_json::json!({"command": "ls", "args": [], "network": true})
        ));
        assert!(!safe(
            serde_json::json!({"command": "ls", "args": [], "background": true})
        ));
        assert!(!safe(
            serde_json::json!({"command": "/bin/cat", "args": ["Cargo.toml"]})
        ));
        assert!(!safe(serde_json::json!({})));
    }
}
