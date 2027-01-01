use std::sync::Arc;

use super::*;
use tempfile::tempdir;

/// The bwrap argv rendered to strings (all entries are OsString).
fn argv_strings(argv: &[std::ffi::OsString]) -> Vec<String> {
    argv.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// The child environment `prepare_child_environment` composed, read back off
/// the command without spawning anything.
fn composed_child_environment(
    scratch: &std::path::Path,
) -> std::collections::BTreeMap<String, String> {
    let mut command = std::process::Command::new("/bin/sh");
    prepare_child_environment(
        &mut command,
        std::path::Path::new("/bin/sh"),
        scratch,
        &[],
        &[],
        &[],
    )
    .unwrap();
    command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn the_sandbox_child_carries_the_shared_env_baseline() {
    // The family-neutral members (locale, terminal hygiene, identity) are
    // one rule shared with every other child family — a fix made there
    // lands here without anyone editing this file.
    let scratch = tempdir().unwrap();
    let composed = composed_child_environment(scratch.path());
    assert_eq!(
        composed.get("LANG").map(String::as_str),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        composed.get("LC_ALL").map(String::as_str),
        Some("en_US.UTF-8")
    );
    assert_eq!(composed.get("TERM").map(String::as_str), Some("dumb"));
    assert_eq!(composed.get("NO_COLOR").map(String::as_str), Some("1"));
    match shared::child_env::host_user_identity() {
        Some((user, logname)) => {
            assert_eq!(composed.get("USER"), Some(&user));
            assert_eq!(composed.get("LOGNAME"), Some(&logname));
            assert_eq!(composed.get("USERNAME"), Some(&user));
        }
        None => assert!(!composed.contains_key("USER")),
    }
    // The family's own delta is untouched: scratch home, sandbox marker.
    let scratch_home = scratch.path().join("home");
    assert_eq!(
        composed.get("HOME").map(String::as_str),
        scratch_home.to_str()
    );
    assert_eq!(
        composed.get("OXAGENT_SANDBOX").map(String::as_str),
        Some("1")
    );
}

/// The reserved-name list `[security] extra_child_env` is validated against
/// and the variables the child-env builders set are a separate, hand-
/// maintained contract. One key the builders own and the reserved list does
/// not name is a key an operator may silently override. They agree today;
/// nothing was holding them there.
///
/// The check is deliberately one-directional and machine-independent: every
/// variable a builder sets must be reserved. The converse cannot be asserted
/// from a composed environment — `prepare_host_environment` forwards a
/// host-passthrough list that varies per machine, and those entries are
/// overridable by design — so the two keys it sets unconditionally are named
/// explicitly below instead.
#[test]
fn every_child_env_key_the_builders_own_is_reserved() {
    let scratch = tempdir().unwrap();
    let composed = composed_child_environment(scratch.path());
    let unreserved: Vec<&String> = composed
        .keys()
        .filter(|key| !config::SECURITY_OWNED_ENV.contains(&key.as_str()))
        .collect();
    assert!(
        unreserved.is_empty(),
        "the sandbox child-env builder sets keys config does not reserve: \
         {unreserved:?}"
    );

    // `prepare_host_environment` — the host-exec family, where
    // `OXAGENT_SANDBOX=0` — also owns these unconditionally.
    for key in ["GIT_TERMINAL_PROMPT", "GH_PROMPT_DISABLED", "EMAIL"] {
        assert!(
            config::SECURITY_OWNED_ENV.contains(&key),
            "{key} is set unconditionally by the host-exec builder and must \
             be reserved against operator override"
        );
    }
}

#[test]
#[cfg(unix)]
fn command_resolution_falls_back_to_the_sandbox_child_path() {
    // An empty host PATH — the GUI-launched-gateway environment, which never
    // sees the shell's rc files — must still resolve a tool that lives in the
    // sandbox child's fixed PATH (`/usr/bin`, `/bin`, …): that is what the
    // exec child sees, so the command genuinely runs. Before this fallback a
    // desktop-launched gateway reported `node` (installed at
    // `/opt/homebrew/bin`) as "not found" and the goal loop burned iterations
    // probing a toolchain the harness claimed was absent.
    let resolved = resolve_command_in(Some(std::ffi::OsString::from("")), &[], "sh");
    assert!(
        resolved.is_ok(),
        "sh must resolve via the child's fixed PATH: {resolved:?}"
    );
    assert!(resolved.unwrap().is_absolute());
}

#[test]
#[cfg(unix)]
fn command_resolution_error_names_the_config_lever() {
    let error = resolve_command_in(None, &[], "definitely-not-a-real-tool-zz")
        .expect_err("an unresolvable command must error");
    let message = error.to_string();
    assert!(
        message.contains("extra_child_path_dirs"),
        "the error must name the config lever: {message}"
    );
    assert!(
        message.contains("cannot succeed"),
        "the error must discourage blind retries: {message}"
    );
}

/// The Rust toolchain's own shim directory must be a resolution scope, not
/// only a child-PATH entry. A gateway launched from a restricted environment
/// (the desktop app's PATH is `/usr/bin:/bin:/usr/sbin:/sbin`, and that is also
/// what a `launchctl`-style launch inherits) cannot resolve `cargo` at all,
/// while the sandboxed child already receives the rustup *toolchain* dirs — so
/// the product could run cargo but would not admit that it can. Every model
/// then hand-wraps `env PATH=~/.cargo/bin:… cargo test`, which is 16 % of all
/// `process_exec` calls on this machine (483 today, ~338 of them cargo) and a
/// wrapper the command policy has to resolve before it can judge anything.
#[test]
fn command_resolution_finds_the_cargo_shims_behind_a_restricted_host_path() {
    let Some(cargo_bin) = host_cargo_bin() else {
        // No rustup installation on this machine — nothing to resolve.
        return;
    };
    let shim_name = if cfg!(target_os = "windows") {
        "cargo.exe"
    } else {
        "cargo"
    };
    assert!(
        cargo_bin.join(shim_name).is_file(),
        "expected a cargo shim in {}",
        cargo_bin.display()
    );

    // An empty host PATH is the restricted-launcher environment.
    let resolved = resolve_command_in(Some(std::ffi::OsString::from("")), &[], "cargo")
        .expect("cargo must resolve behind a restricted host PATH");
    assert!(
        resolved.starts_with(&cargo_bin),
        "cargo must resolve to the rustup shim dir: {}",
        resolved.display()
    );
    assert!(
        resolve_on_safe_path(&[], "cargo").is_some(),
        "the brief's available-runners probe must see cargo too, or the model \
         is told a tool is missing while the child could run it"
    );
}

/// …and the mirror image: a machine with no Rust toolchain must not grow a
/// phantom resolution scope.
#[test]
fn command_resolution_reports_a_missing_toolchain_clearly() {
    let error = resolve_command_in(
        Some(std::ffi::OsString::from("")),
        &[],
        "definitely-not-a-real-tool-zz",
    )
    .expect_err("an unresolvable command must error");
    assert!(
        error.to_string().contains("extra_child_path_dirs"),
        "the error must still name the config lever when no toolchain dir exists"
    );
}

/// The live half of the restricted-launcher case: a Rust toolchain command
/// runs through `process_exec` with no help from the gateway's PATH. Run this
/// suite with a restricted `PATH` (the desktop app's own) to exercise the
/// resolution scope itself; with a normal PATH it still proves the toolchain
/// command survives the sandboxed spawn.
#[tokio::test]
async fn test_process_exec_runs_cargo_through_the_tool() {
    let dir = tempdir().unwrap();
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "cargo",
            vec!["--version".to_string()],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "cargo", "args": ["--version"]}),
        )
        .await
        .unwrap();

    assert!(result.error.is_none(), "cargo must run: {}", result.output);
    assert!(
        result.output.contains("cargo"),
        "cargo --version must report a version: {}",
        result.output
    );
}

/// A full-access child is the host — so it inherited the gateway's PATH
/// verbatim, which made the *top* rung the only rung that cannot run a tool the
/// product itself knows about: `node`, `npm` and `npx` are `/opt/homebrew/bin`
/// entries that resolve their interpreter *through PATH*, so on this machine
/// (desktop gateway PATH `/usr/bin:/bin:/usr/sbin:/sbin`) all three die with
/// "command not found" inside a full-access session — 16 such rows in the
/// retained 30 days, and the standing reason every model hand-wraps
/// `env PATH=…` (483 calls today). The sandboxed child already receives
/// `SAFE_CHILD_PATH`, the rustup toolchain dirs and the cargo shim dir; the host
/// child now receives the same set.
#[test]
fn full_access_child_path_composes_host_plus_toolchain_dirs() {
    // An empty host PATH is the restricted-launcher environment (the seam the
    // gateway's own PATH is read through, so the rule is testable here rather
    // than only on a machine that happens to be restricted).
    let safe_default: Vec<PathBuf> = std::env::split_paths(SAFE_CHILD_PATH).collect();
    assert!(!safe_default.is_empty(), "SAFE_CHILD_PATH has entries");
    let from_empty = host_path_with_toolchains(None, &[]);
    let from_empty_dirs: Vec<PathBuf> = std::env::split_paths(&from_empty).collect();
    for expected in &safe_default {
        assert!(
            from_empty_dirs.contains(expected),
            "the fixed toolchain PATH must survive an empty host PATH ({expected:?} missing): {from_empty_dirs:?}"
        );
    }

    // The host's own entries come first and in order: this rung is the host, so
    // its PATH outranks anything the product appends.
    let host_dirs = [
        PathBuf::from("host-first-dir"),
        PathBuf::from("host-second-dir"),
    ];
    let host = std::env::join_paths(&host_dirs).expect("plain host dir names join");
    let composed = host_path_with_toolchains(Some(host), &[]);
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&composed).collect();
    assert_eq!(
        dirs.iter().take(2).collect::<Vec<_>>(),
        vec![&host_dirs[0], &host_dirs[1]],
        "the host's own PATH entries must lead, in order: {composed:?}"
    );
    for expected in &safe_default {
        assert!(
            dirs.contains(expected),
            "the toolchain dirs must be appended ({expected:?} missing): {dirs:?}"
        );
    }

    // No directory is listed twice — the host PATH usually already carries
    // a safe-default dir, and a duplicate entry is noise the model re-derives from.
    let mut unique = dirs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        dirs.len(),
        "the composed PATH must not repeat a directory: {composed:?}"
    );
}

/// A file that is present but not executable must not shadow the real binary
/// further down the PATH. `execvp` — which the sandboxed child uses — keeps
/// searching past a file it cannot execute, so a resolution that stops at the
/// first existing candidate invents a failure the host does not have: an
/// `env` wrapper left without its execute bit made every `env VAR=… cmd`
/// trampoline die with `sandbox-exec: execvp() of '…/.local/bin/env' failed:
/// Permission denied` while `/usr/bin/env` sat unexamined behind it.
#[test]
#[cfg(unix)]
fn command_resolution_skips_a_present_but_unexecutable_shadow() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let shadow_dir = dir.path().join("shadow");
    let real_dir = dir.path().join("real");
    std::fs::create_dir_all(&shadow_dir).unwrap();
    std::fs::create_dir_all(&real_dir).unwrap();

    let shadow = shadow_dir.join("faketool");
    std::fs::write(&shadow, "not executable").unwrap();
    std::fs::set_permissions(&shadow, std::fs::Permissions::from_mode(0o644)).unwrap();

    let real = real_dir.join("faketool");
    std::fs::write(&real, "#!/bin/sh\ntrue\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();

    let both = format!("{}:{}", shadow_dir.display(), real_dir.display());
    assert_eq!(
        resolve_command_in(
            Some(std::ffi::OsString::from(both.clone())),
            &[],
            "faketool"
        )
        .expect("the runnable binary behind the shadow must resolve"),
        real,
        "a present-but-unexecutable file must not win over a runnable binary"
    );

    // With only the shadow on the PATH the command is genuinely unrunnable,
    // and the error says which file is standing in the way instead of
    // telling the model to install a tool that is already installed.
    let shadow_only = std::ffi::OsString::from(shadow_dir.display().to_string());
    let message = resolve_command_in(Some(shadow_only), &[], "faketool")
        .expect_err("a shadow with no runnable binary behind it must not resolve")
        .to_string();
    assert!(
        message.contains(&shadow.display().to_string()),
        "the error must name the unexecutable file that shadowed the command: \
         {message}"
    );
}

/// The declared `[security] extra_child_path_dirs` are a resolution scope in
/// their own right, and they outrank the ambient host PATH: a GUI-launched
/// gateway inherits launchd's `/usr/bin:/bin:…`, whose `python3` is Apple's,
/// so a declaration that resolved *behind* the host PATH could never win the
/// bare-command case — the lever the not-found error names would be a
/// no-op. This is the seam that makes `command="python3"` honor the
/// operator's declared toolchain dir (e.g. uv's `~/.local/bin` shims).
#[test]
#[cfg(unix)]
fn command_resolution_prefers_declared_extra_path_dirs() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let declared = dir.path().join("declared");
    let ambient = dir.path().join("ambient");
    std::fs::create_dir_all(&declared).unwrap();
    std::fs::create_dir_all(&ambient).unwrap();

    let declared_bin = declared.join("faketool-zz");
    std::fs::write(&declared_bin, "#!/bin/sh\ntrue\n").unwrap();
    std::fs::set_permissions(&declared_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ambient_bin = ambient.join("faketool-zz");
    std::fs::write(&ambient_bin, "#!/bin/sh\ntrue\n").unwrap();
    std::fs::set_permissions(&ambient_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let host_path = std::ffi::OsString::from(ambient.display().to_string());
    let resolved = resolve_command_in(
        Some(host_path.clone()),
        std::slice::from_ref(&declared),
        "faketool-zz",
    )
    .expect("the declared extra dir must resolve");
    assert_eq!(
        resolved, declared_bin,
        "a declared extra dir outranks the ambient host PATH"
    );

    // Without a declaration the ambient host PATH is the only source, so the
    // old behavior is untouched for operators who never declare dirs.
    let resolved = resolve_command_in(Some(host_path), &[], "faketool-zz")
        .expect("the host PATH entry must resolve without a declaration");
    assert_eq!(resolved, ambient_bin);

    // The brief's available-runners probe agrees with resolution, so the hint
    // never names one scope while execution resolves another.
    assert!(
        resolve_on_safe_path(&[declared], "faketool-zz").is_some(),
        "the interpreters probe must see the declared extra dirs"
    );
}

/// The full-access rung composes its child PATH from the host's own entries —
/// the operator's declared extras lead them (deduplicated), because a
/// full-access child that dropped the declaration would make the lever work
/// on every sandboxed rung and silently fail on the top one.
#[test]
fn full_access_child_path_prepends_declared_extras() {
    let dir = tempdir().unwrap();
    let declared = dir.path().join("toolchains");
    std::fs::create_dir_all(&declared).unwrap();

    let host_dirs = [
        PathBuf::from("host-first-dir"),
        PathBuf::from("host-second-dir"),
    ];
    let host = std::env::join_paths(&host_dirs).unwrap();
    let composed = host_path_with_toolchains(Some(host), std::slice::from_ref(&declared));
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&composed).collect();
    assert_eq!(
        dirs.first(),
        Some(&declared),
        "the declaration must lead the composed full-access PATH: {composed:?}"
    );
    assert_eq!(
        &dirs[1..3],
        &host_dirs[..],
        "the host's own entries keep their order behind the declaration"
    );

    // A declaration the host PATH already lists must not land twice.
    let host = std::env::join_paths([PathBuf::from("host-first-dir"), declared.clone()]).unwrap();
    let composed = host_path_with_toolchains(Some(host), std::slice::from_ref(&declared));
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&composed).collect();
    assert_eq!(
        dirs.iter().filter(|dir| **dir == declared).count(),
        1,
        "a declared dir already on the host PATH must not duplicate: {composed:?}"
    );
}

/// The composed full-access child env — not just the resolution seam — must
/// carry the declaration, so tools the child itself launches (a node that
/// resolves its interpreter through PATH) see the operator's toolchain dirs.
#[test]
fn full_access_child_env_path_carries_declared_extras() {
    let dir = tempdir().unwrap();
    let declared = dir.path().join("toolchains");
    std::fs::create_dir_all(&declared).unwrap();

    let mut command = std::process::Command::new("/bin/sh");
    prepare_host_environment(&mut command, std::slice::from_ref(&declared), &[]).unwrap();
    let path = command
        .get_envs()
        .find(|(key, _)| key.to_string_lossy() == "PATH")
        .and_then(|(_, value)| value)
        .map(|value| value.to_string_lossy().into_owned())
        .expect("the full-access builder must set PATH");
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    assert_eq!(
        dirs.first(),
        Some(&declared),
        "the declared extra dirs must lead the child's PATH: {path}"
    );
}

#[test]
#[cfg(unix)]
fn bwrap_argv_ro_binds_system_and_binds_workspace_writable() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let argv = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
        &[],
        Path::new("/usr/bin/python3"),
    ));
    assert_eq!(argv[0], "bwrap");
    assert!(argv.windows(3).any(|w| w == ["--ro-bind", "/", "/"]));
    assert!(argv.windows(2).any(|w| w == ["--dev", "/dev"]));
    assert!(argv.windows(2).any(|w| w == ["--proc", "/proc"]));
    assert!(argv.windows(2).any(|w| w == ["--tmpfs", "/tmp"]));
    assert!(argv.contains(&"--unshare-net".to_string()));
    assert!(argv.windows(3).any(|w| w
        == [
            "--bind",
            &workspace.to_string_lossy(),
            &workspace.to_string_lossy()
        ]));
    assert!(argv.windows(3).any(|w| w
        == [
            "--bind",
            &scratch.to_string_lossy(),
            &scratch.to_string_lossy()
        ]));
    let dash = argv.iter().position(|a| a == "--").unwrap();
    assert_eq!(&argv[dash + 1..], &["/usr/bin/python3"]);
}

#[test]
fn bwrap_argv_mirrors_access_mode_and_network_flag() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();

    // ReadOnly → the workspace is a read-only bind.
    let read_only = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadOnly,
        &scratch,
        &[],
        &[],
        true,
        &[],
        Path::new("/bin/true"),
    ));
    assert!(read_only.windows(3).any(|w| w
        == [
            "--ro-bind",
            &workspace.to_string_lossy(),
            &workspace.to_string_lossy()
        ]));
    // allow_network → no --unshare-net.
    assert!(!read_only.contains(&"--unshare-net".to_string()));

    // None → the workspace is not bound at all.
    let none = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::None,
        &scratch,
        &[],
        &[],
        false,
        &[],
        Path::new("/bin/true"),
    ));
    assert!(
        !none.windows(3).any(|w| {
            (w[0] == "--ro-bind" || w[0] == "--bind")
                && w[1] == workspace.to_string_lossy()
                && w[2] == workspace.to_string_lossy()
        }),
        "None access must leave the workspace unbound"
    );
    assert!(none.contains(&"--unshare-net".to_string()));
}

#[test]
fn bwrap_argv_binds_extra_paths_and_skips_missing_reads() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    let existing_read = dir.path().join("read-root");
    let write_root = dir.path().join("write-root");
    let missing = dir.path().join("does-not-exist");
    for path in [&workspace, &scratch, &existing_read, &write_root] {
        std::fs::create_dir_all(path).unwrap();
    }
    let argv = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[existing_read.clone(), missing.clone()],
        std::slice::from_ref(&write_root),
        false,
        &[],
        Path::new("/bin/true"),
    ));
    assert!(argv.windows(3).any(|w| w
        == [
            "--ro-bind",
            &existing_read.to_string_lossy(),
            &existing_read.to_string_lossy()
        ]));
    assert!(argv.windows(3).any(|w| w
        == [
            "--bind",
            &write_root.to_string_lossy(),
            &write_root.to_string_lossy()
        ]));
    assert!(
        !argv.iter().any(|a| a.contains("does-not-exist")),
        "missing read roots must be skipped"
    );
}

// Symlinked read roots must be skipped: bwrap refuses to mount onto a
// symlink destination, and distros resolve interpreters through symlinks
// (/usr/bin/python3 → python3.13 on Debian/Ubuntu), so binding them crashed
// every such command at bwrap startup. Symlink creation is unix-only.
#[cfg(unix)]
#[test]
fn bwrap_argv_skips_symlinked_read_roots() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let real_interpreter = dir.path().join("python3.13");
    std::fs::write(&real_interpreter, "#!/bin/sh\n").unwrap();
    let interpreter_link = dir.path().join("python3");
    symlink(&real_interpreter, &interpreter_link).unwrap();

    let argv = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[interpreter_link.clone(), real_interpreter.clone()],
        &[],
        false,
        &[],
        Path::new("/bin/true"),
    ));
    assert!(
        !argv
            .windows(3)
            .any(|w| w[1] == interpreter_link.to_string_lossy()),
        "the symlink destination must not be a bind target: {argv:?}"
    );
    assert!(
        argv.windows(3)
            .any(|w| w[1] == real_interpreter.to_string_lossy()),
        "the canonical target must still be bound"
    );
}

// The product-owned state dirs (config dir, home-level .oxagent/.oxmark) are
// tmpfs-shadowed on the bwrap rung: secrets.json, config.toml, and the
// gateway token must be unreadable inside the sandbox even though the system
// root itself is a read-only bind. The mask mounts before the workspace bind
// so an overlapping workspace bind would win.
#[test]
fn bwrap_argv_masks_product_state_dirs_before_workspace_bind() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    let state = dir.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let argv = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
        std::slice::from_ref(&state),
        Path::new("/bin/true"),
    ));
    let mask_at = argv
        .windows(2)
        .position(|w| w == ["--tmpfs", &state.to_string_lossy()])
        .expect("mask path must be tmpfs-shadowed");
    let workspace_bind_at = argv
        .windows(3)
        .position(|w| w[0] == "--bind" && w[1] == workspace.to_string_lossy())
        .expect("workspace bind present");
    assert!(
        mask_at < workspace_bind_at,
        "masks must mount before the workspace bind: {argv:?}"
    );
}

// A state dir that lives *inside* the workspace is the case the
// before-the-bind ordering cannot serve: the workspace bind would restore the
// subtree the tmpfs just shadowed. Those masks mount after every bind, so
// `OXAGENT_CONFIG_DIR=<workspace>/.cfg` is unreadable inside the sandbox too.
#[test]
fn bwrap_argv_masks_an_in_workspace_state_dir_after_the_workspace_bind() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    let nested = workspace.join(".cfg");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let argv = argv_strings(&build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
        std::slice::from_ref(&nested),
        Path::new("/bin/true"),
    ));
    let mask_at = argv
        .windows(2)
        .position(|w| w == ["--tmpfs", &nested.to_string_lossy()])
        .expect("an in-workspace mask must be tmpfs-shadowed");
    let workspace_bind_at = argv
        .windows(3)
        .position(|w| w[0] == "--bind" && w[1] == workspace.to_string_lossy())
        .expect("workspace bind present");
    let command_at = argv
        .iter()
        .position(|argument| argument == "--")
        .expect("argv separator present");
    assert!(
        mask_at > workspace_bind_at && mask_at < command_at,
        "an in-workspace mask must mount after the binds it has to outlive: {argv:?}"
    );
}

// The macOS rung needs the deny too. The profile is deny-default, so an
// out-of-tree state dir is unreadable by construction — but the workspace
// grant covers a state dir that lives *inside* the tree, and only a later
// `(deny file-read* (subpath …))` keeps the gateway token out of a sandboxed
// command's reach. Rules resolve last-match-wins, so ordering is the contract.
#[test]
fn macos_profile_denies_an_in_workspace_state_dir_after_the_workspace_grant() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let scratch = dir.path().join("scratch");
    let nested = workspace.join(".cfg");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();

    let profile = build_macos_sandbox_profile_with_masks(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
        std::slice::from_ref(&nested),
    );
    let escaped_workspace = escape_sandbox_value(&workspace);
    let escaped_nested = escape_sandbox_value(&nested);
    let grant_at = profile
        .lines()
        .position(|line| line.starts_with("(allow file-read*") && line.contains(&escaped_workspace))
        .unwrap_or_else(|| panic!("the workspace read grant must be present:\n{profile}"));
    let deny_at = profile
        .lines()
        .position(|line| line.starts_with("(deny file-read*") && line.contains(&escaped_nested))
        .unwrap_or_else(|| panic!("an in-workspace mask must be denied:\n{profile}"));
    assert!(
        deny_at > grant_at,
        "the mask deny must follow the grant it has to override:\n{profile}"
    );
    assert!(
        profile
            .lines()
            .any(|line| line.starts_with("(deny file-write*") && line.contains(&escaped_nested)),
        "a masked state dir must not be writable either:\n{profile}"
    );
}

// Mask filtering: only existing directories survive, and a candidate that
// *contains* the workspace is rejected — it would leave the workspace bind
// without a mount point and deny a dev instance its own files. A candidate
// *inside* the workspace is kept (it masks that subtree: the documented dev
// pattern keeps `OXAGENT_CONFIG_DIR` in the tree), and a plain file is not a
// mount point. The rules live in
// `shared::workspace::workspace_state_masks` (pinned there); what this seam
// covers is that the tools' mask set is exactly that.
#[test]
fn mask_paths_skip_missing_non_dir_and_workspace_containing() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let state_dir = dir.path().join("state");
    let plain_file = dir.path().join("file.txt");
    let inside_workspace = workspace.join("nested");
    let missing = dir.path().join("not-created-yet");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(&plain_file, "x").unwrap();
    std::fs::create_dir_all(&inside_workspace).unwrap();

    // One existing state dir survives alongside a plain file and a candidate
    // that does not exist yet.
    let masks = mask_paths_from(vec![state_dir.clone(), plain_file, missing], &workspace);
    assert_eq!(masks, vec![state_dir.canonicalize().unwrap()]);

    // A candidate that contains the workspace...
    let masks = mask_paths_from(vec![dir.path().to_path_buf()], &workspace);
    assert!(masks.is_empty(), "{masks:?}");
    // ...is dropped, while one sitting inside the workspace survives and masks
    // that subtree — the config dir can legitimately live there.
    let masks = mask_paths_from(vec![inside_workspace.clone()], &workspace);
    assert_eq!(masks, vec![inside_workspace.canonicalize().unwrap()]);

    // A workspace nested inside the state dir keeps an empty mask set — the
    // drill fixture (OXAGENT_CONFIG_DIR holding the session workspace).
    let nested = state_dir.join("workspace").join("session-a");
    std::fs::create_dir_all(&nested).unwrap();
    let masks = mask_paths_from(vec![state_dir], &nested);
    assert!(masks.is_empty(), "{masks:?}");
}

#[test]
fn bwrap_probe_is_fail_closed_on_this_machine() {
    // The probe gates the Linux branch: on any machine that cannot start a
    // minimal bwrap sandbox (including macOS CI and Ubuntu runners where
    // AppArmor blocks unprivileged user namespaces), the sandbox must report
    // unavailable rather than select a broken bwrap rung.
    if bwrap_available() {
        let probe = std::process::Command::new("bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--unshare-user",
                "--",
                "/bin/sh",
                "-c",
                "true",
            ])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        assert!(probe, "bwrap_available() promised a usable sandbox");
    }
}

pub(super) fn test_ctx(workspace: std::path::PathBuf) -> ToolContext {
    test_ctx_with_config(workspace, config::Config::default())
}

/// `extra_child_path_dirs` that force command resolution onto the SYSTEM
/// interpreter, or empty when this host has none.
///
/// A test that drives `python3` through the sandbox is asking whether the
/// guarded exec, the plan-mode clamp or the lint engine works — not which
/// Python the developer happens to have. `resolve_on_safe_path` prefers the
/// host PATH, and on a machine where `python3` is uv's symlink chain under
/// `~/.local/bin` the default Seatbelt profile cannot exec it: the chain's
/// intermediate directory and the interpreter's own stdlib sit outside the
/// profile's grants, so the child dies with `execvp() … Operation not
/// permitted` before the assertion under test runs. That is a host fact, and
/// pinning it made four tests fail on a clean `origin/main` while the engine
/// they cover was fine. `/usr/bin` is granted as a subtree by every rung, so
/// preferring it keeps the assertion's teeth on every machine.
pub(super) fn sandbox_interpreter_path_dirs() -> Vec<String> {
    let system = std::path::Path::new("/usr/bin");
    if system.join("python3").is_file() {
        vec![system.to_string_lossy().into_owned()]
    } else {
        Vec::new()
    }
}

/// Build a [`ToolContext`] from a caller-owned `Config`. Tests that need a
/// non-default policy/prefix set mutate a local `Config` first, then hand
/// it here — `ToolContext.config` is an `Arc<Config>` (shared, read-only),
/// so the mutation must happen before the `Arc` wraps it.
pub(super) fn test_ctx_with_config(
    workspace: std::path::PathBuf,
    config: config::Config,
) -> ToolContext {
    ToolContext {
        session_id: "test".to_string(),
        user_id: None,
        channel: "test".to_string(),
        workspace,
        config: Arc::new(config),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
        orchestrator: None,
        consult_broker: None,
        router_probe: None,
        benchmark_broker: None,
        benchmark_control: None,
        wave_channel: None,
        approval_policy_override: None,
        sandbox_mode_override: None,
        additional_workspaces: Vec::new(),
        context_window: None,
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    }
}

fn validation_workspace() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "hello").unwrap();
    std::fs::write(dir.path().join("other.txt"), "world").unwrap();
    std::fs::write(dir.path().join("db.sqlite"), "").unwrap();
    dir
}

#[test]
fn available_interpreters_only_reports_resolvable_names() {
    // The advertised set must be a subset of the candidate set, and every
    // reported name must actually resolve against SAFE_CHILD_PATH (the
    // child's PATH). We don't hardcode which names are present — that's
    // host-dependent — but the subset/consistency contract must hold on
    // any machine. Also assert `python3` presence is reported iff it
    // resolves, which is the specific misnaming the hint exists to prevent.
    let reported = available_interpreters(&config::Config::default());
    for name in &reported {
        assert!(
            resolve_on_safe_path(&[], name).is_some(),
            "`{name}` advertised but not resolvable on SAFE_CHILD_PATH"
        );
    }
    assert_eq!(
        reported.contains(&"python3"),
        resolve_on_safe_path(&[], "python3").is_some(),
        "python3 must be advertised exactly when it resolves"
    );
}

#[test]
fn child_path_keeps_toolchain_siblings_available() {
    let executable = Path::new("/private/tmp/toolchain/bin/cargo");
    let path = child_path_for(executable, &[]);
    let directories: Vec<_> = std::env::split_paths(std::ffi::OsStr::new(&path)).collect();

    assert_eq!(
        directories.first().map(PathBuf::as_path),
        executable.parent()
    );
    for safe_dir in std::env::split_paths(SAFE_CHILD_PATH) {
        assert!(
            directories.contains(&safe_dir),
            "safe default {safe_dir:?} must be on the child PATH: {directories:?}"
        );
    }
}

#[test]
fn child_path_includes_extra_toolchain_dirs_before_the_safe_default() {
    // F2 (e2e audit): configured per-user toolchain dirs (swiftly, cargo)
    // must land on the child PATH ahead of the fixed safe default. The
    // executable lives outside every safe default dir on purpose: on
    // merged-usr Linux /bin/ls canonicalizes to /usr/bin/ls, so the
    // canonical-parent entry would legitimately sit ahead of the extras and
    // alias this ordering assertion.
    let executable = Path::new("/opt/toolchains/current/bin/ls");
    let extra = vec![PathBuf::from("/Users/tester/.swiftly/bin")];
    let path = child_path_for(executable, &extra);
    let directories: Vec<_> = std::env::split_paths(std::ffi::OsStr::new(&path)).collect();
    let swiftly = directories
        .iter()
        .position(|directory| directory == Path::new("/Users/tester/.swiftly/bin"))
        .expect("swiftly bin must be on the child PATH");
    let safe_entries: Vec<PathBuf> = std::env::split_paths(SAFE_CHILD_PATH).collect();
    assert!(!safe_entries.is_empty(), "SAFE_CHILD_PATH is non-empty");
    let safe_first = directories
        .iter()
        .position(|directory| directory == &safe_entries[0])
        .expect("safe default must still be present");
    assert!(swiftly < safe_first, "extra dirs must win resolution order");
}

#[test]
fn sandbox_profile_allowlists_ancestor_dirs_for_realpath() {
    // macOS `realpath` walks from root, reading each ancestor directory's
    // metadata. A `(subpath "/opt/homebrew")` rule alone does NOT let the
    // walk descend into /opt/homebrew — /opt must be allowed literally.
    // Without this, every Homebrew interpreter fails to even start with
    // "realpath: ... Operation not permitted". Assert the profile emits a
    // literal allow for each ancestor of an allowlisted root.
    let profile = build_macos_sandbox_profile(
        Path::new("/tmp/ws"),
        WorkspaceAccess::ReadWrite,
        Path::new("/tmp/scratch"),
        &[],
        &[],
        false,
    );
    // /opt/homebrew is a built-in read root; its ancestor /opt must appear
    // as a literal allow.
    assert!(
        profile.contains("(allow file-read* (literal \"/opt\"))"),
        "profile must allow the /opt ancestor literally so realpath can walk into /opt/homebrew"
    );
    // The workspace's own ancestors too (e.g. /tmp).
    assert!(
        profile.contains("(allow file-read* (literal \"/tmp\"))"),
        "profile must allow the /tmp ancestor literally for the workspace realpath walk"
    );
}

#[test]
fn sandbox_profile_reads_xcode_select_link_and_developer_dirs() {
    // macOS toolchains locate the active SDK through the xcode-select
    // symlink at /var/db/xcode_select_link (e2e soak F8). Without read
    // access to that path the linker dies with "SDK does not exist" for
    // every Rust binary that links, even though the CommandLineTools
    // directories themselves are allowlisted. Allow the symlink chain
    // explicitly.
    let profile = build_macos_sandbox_profile(
        Path::new("/tmp/ws"),
        WorkspaceAccess::ReadWrite,
        Path::new("/tmp/scratch"),
        &[],
        &[],
        false,
    );
    assert!(
        profile.contains("(allow file-read* (literal \"/var/db/xcode_select_link\"))"),
        "profile must allow the xcode-select symlink itself"
    );
    // Seatbelt enforces the canonical kernel path — the /private spelling is
    // the one that actually matches at enforcement time.
    assert!(
        profile.contains("(allow file-read* (literal \"/private/var/db/xcode_select_link\"))"),
        "profile must allow the xcode-select symlink under its /private spelling"
    );
    assert!(
        profile.contains("(allow file-read* (subpath \"/Library/Developer/CommandLineTools\"))"),
        "profile must allow the CommandLineTools SDK tree"
    );
    assert!(
        profile.contains("(allow file-read* (subpath \"/Applications/Xcode.app\"))"),
        "profile must allow the full-Xcode SDK tree"
    );
    // The `xcode-select` *shim* reads a second symlink — `/var/select/
    // developer_dir` — and that is the one every toolchain shim resolves
    // through: `/usr/bin/python3`, `xcrun`, `clang`, and any `git` hook that
    // shells out to a compiler. Without it a sandboxed child gets
    // "unable to read data link at '/var/select/developer_dir' … Operation
    // not permitted", and every one of those tools answers "No developer
    // tools were found" — the failure that
    // `lints_python_files_when_python_is_available` was filed as
    // *environmental* for weeks.
    assert!(
        profile.contains("(allow file-read* (literal \"/var/select/developer_dir\"))"),
        "profile must allow the xcode-select data link the shims read"
    );
    assert!(
        profile.contains("(allow file-read* (literal \"/private/var/select/developer_dir\"))"),
        "…under its /private spelling too, the one seatbelt matches"
    );
    for path in ["/var/select/sh", "/private/var/select/sh"] {
        assert!(
            profile.contains(&format!("(allow file-read* (literal \"{path}\"))")),
            "profile must allow the shell shim path {path}"
        );
    }
    // Xcode's licence gate reads its acceptance record from this one plist
    // before it will run a tool out of the full developer dir, and a child
    // that cannot read it answers "You have not agreed to the Xcode license
    // agreements" with exit 69 — a licence complaint on a host whose licence
    // is accepted, reachable through a declared `extra_child_env`
    // DEVELOPER_DIR. A literal, so this costs one file and not an enumerable
    // `/Library/Preferences`.
    assert!(
        profile.contains(
            "(allow file-read* (literal \"/Library/Preferences/com.apple.dt.Xcode.plist\"))"
        ),
        "profile must let a child read the Xcode licence acceptance record"
    );
    assert!(
        !profile.contains("subpath \"/Library/Preferences\""),
        "the licence receipt must not open up the whole preferences directory"
    );
}

/// The behavioural half for the *full-Xcode* developer dir: a sandboxed child
/// pointed at Xcode (rather than the Command Line Tools that `xcode-select`
/// reports on most hosts) must still get past Xcode's own licence gate.
///
/// The trap this pins is the one that reads as a lie. The gate consults its
/// acceptance record under `/Library/Preferences`, which a deny-default
/// profile does not cover, so the child is told "You have not agreed to the
/// Xcode license agreements" and exits 69 — on a machine whose licence IS
/// accepted and whose full-access children compile and link fine, because
/// only the sandbox cannot read the receipt. `xcode-select -p` on this host
/// reports the Command Line Tools, so a child that inherits no DEVELOPER_DIR
/// never walks this path and the bug stays invisible until an operator
/// declares `[security.extra_child_env] DEVELOPER_DIR` (or the ambient
/// developer dir is full Xcode).
///
/// `scratch HOME is disposable and fresh per session`, so this also pins the
/// cold-cache half: a warm `xcrun` cache from an earlier host run must not be
/// what makes the gate pass.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn sandboxed_child_passes_the_xcode_license_gate() {
    // The gate only exists in full Xcode: a host without it never had the
    // trap, and pointing a child at a developer dir that is not installed
    // would fail for an unrelated reason.
    let xcode_developer_dir = Path::new("/Applications/Xcode.app/Contents/Developer");
    if !xcode_developer_dir.exists() {
        return;
    }
    // Only a host that can resolve full Xcode AT ALL can show the sandbox
    // half of this trap. With an unagreed licence, or an install whose SDK is
    // missing, `xcrun --show-sdk-path` falls back to the Command Line Tools
    // even outside the sandbox — so the assertion below would be measuring
    // this host's licence state rather than the sandbox's grants. Probe the
    // host first; the sandbox assertion keeps its teeth wherever the host
    // resolves Xcode.
    let host_resolves_full_xcode = std::process::Command::new("xcrun")
        .arg("--show-sdk-path")
        .env("DEVELOPER_DIR", xcode_developer_dir)
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).contains("/Applications/Xcode.app"))
        .unwrap_or(false);
    if !host_resolves_full_xcode {
        eprintln!(
            "skipping: this host cannot resolve full Xcode (licence unagreed or SDK missing)"
        );
        return;
    }
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.extra_child_env.insert(
        "DEVELOPER_DIR".to_string(),
        xcode_developer_dir.to_string_lossy().into_owned(),
    );
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "xcrun", "args": ["--show-sdk-path"]}),
        )
        .await
        .unwrap();

    assert!(
        !result.output.contains("agreed to the Xcode license"),
        "the sandbox must not fake an unaccepted licence: {}",
        result.output
    );
    assert!(
        result.output.contains("/Applications/Xcode.app"),
        "the child must have resolved the full-Xcode SDK rather than falling \
         back to the Command Line Tools: {}",
        result.output
    );
}

/// The behavioural half: a sandboxed child resolves the developer dir.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn sandboxed_child_resolves_the_active_developer_dir() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "xcrun", "args": ["--show-sdk-path"]}),
        )
        .await
        .unwrap();

    // Skip a host without Xcode rather than fail there: the contract is that
    // the sandbox never *denies* the lookup, not that Xcode is installed.
    if result
        .output
        .contains("unable to get active developer directory")
        || result.output.contains("No developer tools")
    {
        return;
    }
    assert!(
        !result.output.contains("Operation not permitted")
            && !result.output.contains("unable to read data link"),
        "the sandbox must let a child read the developer dir: {}",
        result.output
    );
}

#[test]
fn sandbox_profile_allows_ssl_configuration_without_network() {
    let profile = build_macos_sandbox_profile(
        Path::new("/tmp/ws"),
        WorkspaceAccess::ReadWrite,
        Path::new("/tmp/scratch"),
        &[],
        &[],
        false,
    );
    assert!(
        profile.contains("(allow file-read* (subpath \"/private/etc/ssl\"))"),
        "toolchains need system SSL configuration even when network access is disabled"
    );
    assert!(
        !profile.contains("(allow network*)"),
        "SSL configuration access must not imply network access"
    );
}

#[tokio::test]
async fn test_workspace_read_operation_returns_structured_data() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("main.rs"), "one\ntwo\nthree\n").unwrap();

    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "read", "path": "main.rs", "start_line": 2, "end_line": 3}),
        )
        .await
        .unwrap();

    assert_eq!(result.output, "two\nthree\n");
    let data = result.data.unwrap();
    assert_eq!(data["path"], "main.rs");
    assert_eq!(data["start_line"], 2);
    assert_eq!(data["end_line"], 3);
    assert_eq!(data["content"], "two\nthree\n");
}

#[tokio::test]
async fn test_workspace_read_window_short_of_end_names_the_next_page() {
    // The corpus's dominant re-read loop: a window that stopped short of the
    // end gets re-read whole — capped again, same bytes, new turn. The
    // served text carries the exact continuation so paging needs no guess
    // (the model reads the output text, not this result's data sidecar).
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("page.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();

    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "read", "path": "page.txt", "start_line": 1, "end_line": 2}),
        )
        .await
        .unwrap();

    assert_eq!(
        result.output,
        "one\ntwo\n[showing lines 1-2 of 5 — continue with start_line=3]"
    );

    // A window that reaches the end says nothing — there is no next page.
    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "read", "path": "page.txt", "start_line": 3, "end_line": 5}),
        )
        .await
        .unwrap();
    assert_eq!(result.output, "three\nfour\nfive\n");
}

#[tokio::test]
async fn test_workspace_list_operation_is_sorted_and_structured() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("z.txt"), "z").unwrap();
    std::fs::write(workspace.join("a.txt"), "a").unwrap();

    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "list", "max_depth": 1}),
        )
        .await
        .unwrap();

    assert_eq!(result.output, "a.txt\nz.txt");
    let data = result.data.unwrap();
    assert_eq!(data["entries"][0]["path"], "a.txt");
    assert_eq!(data["entries"][1]["path"], "z.txt");
}

#[tokio::test]
async fn test_workspace_list_truncation_says_so_in_the_output() {
    // An unexplained cut reads as the complete set — the model then treats
    // the first page as everything. The flag rides the data sidecar the
    // model never sees; the pointer rides the output text it does.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(workspace.join(name), "x").unwrap();
    }

    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "list", "max_depth": 1, "max_results": 2}),
        )
        .await
        .unwrap();

    let output = result.output;
    assert!(
        output.contains("(showing first 2 entries — more match; raise max_results"),
        "truncated listing must say so: {output}"
    );
    let data = result.data.unwrap();
    assert_eq!(data["truncated"], true);

    // Under the cap the listing stays bare.
    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "list", "max_depth": 1, "max_results": 10}),
        )
        .await
        .unwrap();
    assert!(!result.output.contains("showing first"));
}

#[tokio::test]
async fn test_workspace_search_operation_returns_structured_matches() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn demo() {}\n").unwrap();

    let result = InspectionEngine
        .execute(
            test_ctx(workspace.to_path_buf()),
            serde_json::json!({"operation": "search", "query": "d.m[o]", "path": "src"}),
        )
        .await
        .unwrap();

    assert!(result.output.contains("src/lib.rs:1"));
    let data = result.data.unwrap();
    assert_eq!(data["matches"][0]["path"], "src/lib.rs");
    assert_eq!(data["matches"][0]["line"], 1);
}

#[test]
fn canonical_inspection_tools_have_separate_contracts() {
    let schemas = [ReadTool.schema(), GrepTool.schema(), GlobTool.schema()];
    assert_eq!(
        schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "grep", "glob"]
    );
    for schema in schemas {
        assert_eq!(schema.parameters["additionalProperties"], false);
        assert!(!schema.description.trim().is_empty());
    }
}

#[tokio::test]
async fn canonical_inspection_tools_delegate_to_hardened_engine() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn demo() {}\n").unwrap();
    std::fs::write(workspace.join("README.md"), "demo\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let read = ReadTool
        .execute(ctx.clone(), serde_json::json!({"path": "src/lib.rs"}))
        .await
        .unwrap();
    assert_eq!(read.tool_name, "read");
    assert!(read.output.contains("pub fn demo"));

    let grep = GrepTool
        .execute(
            ctx.clone(),
            serde_json::json!({"query": "pub fn", "path": "src"}),
        )
        .await
        .unwrap();
    assert_eq!(grep.tool_name, "grep");
    assert!(grep.output.contains("src/lib.rs:1"));

    let glob = GlobTool
        .execute(
            ctx,
            serde_json::json!({"pattern": "**/*.rs", "max_depth": 4}),
        )
        .await
        .unwrap();
    assert_eq!(glob.tool_name, "glob");
    assert_eq!(glob.output, "src/lib.rs");
}

#[tokio::test]
async fn grep_accepts_pattern_alias_for_query() {
    // Models habitually send rg's `pattern` flag name (the live DB recorded
    // 15 hard rejections; the sibling `glob` tool's required key IS
    // `pattern`, so the slip is natural). The alias must behave identically
    // to `query` instead of rejecting as an unknown field.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn demo() {}\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(ctx, serde_json::json!({"pattern": "pub fn", "path": "src"}))
        .await
        .unwrap();
    assert_eq!(grep.tool_name, "grep");
    assert!(
        grep.output.contains("src/lib.rs:1"),
        "got: {:?}",
        grep.output
    );
}

#[tokio::test]
async fn grep_context_serves_surrounding_lines() {
    // The corpus's top grep-usage failure class: the model reaches for
    // `context` (rg's `-C`) and is rejected. With it served, the wire view
    // uses rg's separator convention — `path-line: text` for context,
    // `path:line: text` for the match — so the model can tell what matched
    // from what surrounds it.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let content = (1..=10).map(|n| format!("line {n}\n")).collect::<String>();
    std::fs::write(workspace.join("src/lib.rs"), content).unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(
            ctx,
            serde_json::json!({"query": "line 5", "path": "src", "context": 2}),
        )
        .await
        .unwrap();
    let lines: Vec<&str> = grep.output.lines().collect();
    assert_eq!(lines.len(), 5, "got: {:?}", grep.output);
    assert!(
        lines[0].starts_with("src/lib.rs-3: "),
        "got: {:?}",
        lines[0]
    );
    assert!(
        lines[1].starts_with("src/lib.rs-4: "),
        "got: {:?}",
        lines[1]
    );
    assert!(
        lines[2].starts_with("src/lib.rs:5: "),
        "got: {:?}",
        lines[2]
    );
    assert!(
        lines[3].starts_with("src/lib.rs-6: "),
        "got: {:?}",
        lines[3]
    );
    assert!(
        lines[4].starts_with("src/lib.rs-7: "),
        "got: {:?}",
        lines[4]
    );
    // The data sidecar carries the same context for programmatic readers.
    let data = grep.data.unwrap();
    let matches = data["matches"].as_array().unwrap();
    assert_eq!(matches[0]["context_before"].as_array().unwrap().len(), 2);
    assert_eq!(matches[0]["context_after"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn grep_context_defaults_to_off() {
    // The common case stays clean: no context param means no `-` lines.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let content = (1..=10).map(|n| format!("line {n}\n")).collect::<String>();
    std::fs::write(workspace.join("src/lib.rs"), content).unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(ctx, serde_json::json!({"query": "line 5", "path": "src"}))
        .await
        .unwrap();
    assert_eq!(grep.output.lines().count(), 1, "got: {:?}", grep.output);
    assert!(grep.output.starts_with("src/lib.rs:5: "));
}

#[tokio::test]
async fn grep_context_is_clamped() {
    // A wide context on a dense file must not blow the wire budget on its
    // own: context 999 serves at most MAX_CONTEXT_LINES lines per side.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let mut content = String::from("needle\n");
    for n in 2..=25 {
        content.push_str(&format!("haystack {n}\n"));
    }
    std::fs::write(workspace.join("src/lib.rs"), content).unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(
            ctx,
            serde_json::json!({"query": "needle", "path": "src", "context": 999}),
        )
        .await
        .unwrap();
    let lines: Vec<&str> = grep.output.lines().collect();
    // 1 match + 10 after-lines (no before-lines: the match is on line 1).
    assert_eq!(lines.len(), 11, "got: {:?}", grep.output);
    assert!(lines[0].starts_with("src/lib.rs:1: "));
    assert!(lines[10].starts_with("src/lib.rs-11: "));
}

#[tokio::test]
async fn grep_context_marks_context_lines_that_are_matches() {
    // Two matches within one context window: the shared line must render
    // with `:` (it matched) in both positions, never `-` — a `-` on a
    // matching line tells the model the opposite of the truth.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let mut content = String::new();
    for n in 1..=5 {
        content.push_str(&format!("needle {n}\n"));
    }
    std::fs::write(workspace.join("src/lib.rs"), content).unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(
            ctx,
            serde_json::json!({"query": "needle", "path": "src", "context": 1}),
        )
        .await
        .unwrap();
    let lines: Vec<&str> = grep.output.lines().collect();
    // 5 matches; each interior match renders 3 lines (before, match,
    // after), the edge matches 2 — 13 total, and every line in this file
    // is a match, so every separator is `:`.
    assert_eq!(lines.len(), 13, "got: {:?}", grep.output);
    for line in lines {
        assert!(
            line.starts_with("src/lib.rs:"),
            "context line rendered as non-match: {line}"
        );
    }
}

#[tokio::test]
async fn canonical_inspection_tools_say_no_matches_explicitly() {
    // A blank success output reads as "tool malfunctioned" to a model and
    // invites endless pattern-spelling retries (observed: one plan-mode run
    // burned ~25 glob calls re-spelling `**/*` against an empty workspace).
    // Both tools must say plainly that nothing matched.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("README.md"), "demo\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let glob = GlobTool
        .execute(
            ctx.clone(),
            serde_json::json!({"pattern": "**/*.zzz", "max_depth": 4}),
        )
        .await
        .unwrap();
    assert_eq!(glob.tool_name, "glob");
    assert!(
        glob.output.contains("no matches") && glob.output.contains('0'),
        "glob must report zero matches explicitly, got: {:?}",
        glob.output
    );
    assert!(
        glob.error.is_none(),
        "zero matches is a successful result, not an error"
    );
    // The default hidden-entry skip must be named on a zero match — a glob
    // rooted at a dot-directory (`.oxagent/…`) otherwise reads as the path
    // not existing (observed: a loop-and-ledger audit run burned four glob
    // calls re-spelling patterns against `.oxagent/experiments`).
    assert!(
        glob.output.contains("hidden entries are skipped"),
        "zero matches under the default must mention the hidden-entry skip, got: {:?}",
        glob.output
    );

    // With include_hidden the plain zero-match message returns — the skip is
    // no longer a candidate explanation.
    let glob_hidden = GlobTool
        .execute(
            ctx.clone(),
            serde_json::json!({"pattern": "**/*.zzz", "max_depth": 4, "include_hidden": true}),
        )
        .await
        .unwrap();
    assert!(
        glob_hidden.output.contains("no matches")
            && !glob_hidden.output.contains("hidden entries are skipped"),
        "include_hidden zero matches must not suggest the skip, got: {:?}",
        glob_hidden.output
    );
    // And the hint is actionable: the same pattern with include_hidden finds
    // dot-directory content.
    std::fs::create_dir_all(workspace.join(".oxagent/experiments")).unwrap();
    std::fs::write(workspace.join(".oxagent/experiments/note.md"), "x\n").unwrap();
    let glob_found = GlobTool
        .execute(
            ctx.clone(),
            serde_json::json!({"pattern": "**/*.md", "max_depth": 6, "include_hidden": true}),
        )
        .await
        .unwrap();
    assert!(
        glob_found.output.contains(".oxagent/experiments/note.md"),
        "include_hidden must reach dot-directories, got: {:?}",
        glob_found.output
    );

    let grep = GrepTool
        .execute(ctx, serde_json::json!({"query": "absent-substring-zz"}))
        .await
        .unwrap();
    assert_eq!(grep.tool_name, "grep");
    assert!(
        grep.output.contains("no matches") && grep.output.contains("absent-substring-zz"),
        "grep must report zero matches explicitly, got: {:?}",
        grep.output
    );
}

#[tokio::test]
async fn glob_never_lists_git_plumbing_even_with_include_hidden() {
    // An `inline` benchmark cell is an empty tree plus `git init`, so its
    // `.git/` is the only thing on disk. With `include_hidden` a `**/*` walk
    // returned exactly that plumbing (`.git/COMMIT_EDITMSG`, `.git/HEAD`,
    // `.git/hooks/*.sample`) and the cell read the hook samples as the
    // project's existing files. VCS internals are never an answer.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join(".git/hooks")).unwrap();
    std::fs::write(workspace.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        workspace.join(".git/hooks/pre-commit.sample"),
        "#!/bin/sh\n",
    )
    .unwrap();
    std::fs::create_dir_all(workspace.join(".oxagent")).unwrap();
    std::fs::write(workspace.join(".oxagent/keep.md"), "x\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let glob = GlobTool
        .execute(
            ctx.clone(),
            serde_json::json!({"pattern": "**/*", "max_depth": 6, "include_hidden": true}),
        )
        .await
        .unwrap();
    assert!(
        !glob.output.contains(".git/"),
        "git plumbing must never reach a listing, got: {:?}",
        glob.output
    );
    // The prune is `.git`-specific: other dot-directories still come through,
    // so `include_hidden` keeps its documented meaning.
    assert!(
        glob.output.contains(".oxagent/keep.md"),
        "include_hidden must still reach non-git dot-directories, got: {:?}",
        glob.output
    );
}

#[tokio::test]
async fn glob_pattern_reaches_beyond_the_default_depth() {
    // The historical default depth of 2 truncated every pattern reaching one
    // level deeper: `src/render/*` reported "no matches" for an existing file
    // while the very next `read` succeeded, and `**/*.js` missed nested
    // directories — a live session burned several turns hand-listing dirs.
    // The pattern must drive the walk depth without an explicit max_depth.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src/render")).unwrap();
    std::fs::create_dir_all(workspace.join("src/ui")).unwrap();
    std::fs::write(workspace.join("src/main.js"), "export {};\n").unwrap();
    std::fs::write(workspace.join("src/render/entities.js"), "export {};\n").unwrap();
    std::fs::write(workspace.join("src/ui/hud.js"), "export {};\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let glob = GlobTool
        .execute(ctx.clone(), serde_json::json!({"pattern": "src/render/*"}))
        .await
        .unwrap();
    assert!(
        glob.output.contains("src/render/entities.js"),
        "subdirectory glob must match an existing file without max_depth, got: {:?}",
        glob.output
    );

    let doublestar = GlobTool
        .execute(ctx.clone(), serde_json::json!({"pattern": "**/*.js"}))
        .await
        .unwrap();
    assert!(
        doublestar.output.contains("src/render/entities.js")
            && doublestar.output.contains("src/ui/hud.js")
            && doublestar.output.contains("src/main.js"),
        "`**` must span nested directories, got: {:?}",
        doublestar.output
    );

    let scoped = GlobTool
        .execute(ctx, serde_json::json!({"pattern": "src/**/*.js"}))
        .await
        .unwrap();
    assert!(
        scoped.output.contains("src/render/entities.js"),
        "`src/**/*.js` must match nested files, got: {:?}",
        scoped.output
    );
}

#[tokio::test]
async fn glob_brace_alternates_expand() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("main.js"), "export {};\n").unwrap();
    std::fs::write(workspace.join("index.html"), "<html></html>\n").unwrap();
    std::fs::write(workspace.join("notes.txt"), "plain\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let glob = GlobTool
        .execute(ctx, serde_json::json!({"pattern": "*.{js,html}"}))
        .await
        .unwrap();
    assert!(
        glob.output.contains("main.js") && glob.output.contains("index.html"),
        "brace alternates must match every listed extension, got: {:?}",
        glob.output
    );
    assert!(
        !glob.output.contains("notes.txt"),
        "brace alternates must not match unlisted extensions, got: {:?}",
        glob.output
    );
}

#[tokio::test]
async fn test_workspace_patch_prevalidates_before_writing() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\n").unwrap();
    // This test exercises prevalidation, not the approval gate — set the
    // policy to allow writes without a broker.
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(workspace.to_path_buf(), config);

    let error = WorkspacePatchTool
        .execute(
            ctx.clone(),
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "beta", "new_text": "BETA"},
                {"op": "delete", "path": "missing.txt"}
            ]}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("missing.txt"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "alpha\nbeta\n"
    );

    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "beta", "new_text": "BETA"},
                {"op": "create", "path": "new/nested.txt", "content": "new\n"}
            ]}),
        )
        .await
        .unwrap();
    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "alpha\nBETA\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("new/nested.txt")).unwrap(),
        "new\n"
    );
}

#[tokio::test]
async fn test_workspace_patch_emits_a_unified_diff_per_changed_file() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "beta", "new_text": "BETA"},
                {"op": "create", "path": "new/nested.txt", "content": "new\n"}
            ]}),
        )
        .await
        .unwrap();
    let data = result.data.unwrap();
    let diffs = data["file_diffs"].as_array().unwrap();
    assert_eq!(diffs.len(), 2, "one diff per changed file: {diffs:?}");
    // The transcript's parser keys files off the `diff --git` line — a bare
    // `---/+++/@@` block parses to nothing — so the header has to be there.
    let edit = diffs[0]["diff"].as_str().unwrap();
    assert_eq!(diffs[0]["path"], "edit.txt");
    assert_eq!(diffs[0]["truncated"], false);
    assert!(
        edit.starts_with("diff --git a/edit.txt b/edit.txt\n"),
        "{edit}"
    );
    assert!(edit.contains("-beta\n+BETA\n"), "{edit}");
    // The diff is the model-invisible half of the result: it rides `data`,
    // which no provider request carries, while `output` stays as it was.
    let created = diffs[1]["diff"].as_str().unwrap();
    assert_eq!(diffs[1]["path"], "new/nested.txt");
    assert!(
        created.contains("--- /dev/null\n+++ b/new/nested.txt\n"),
        "{created}"
    );
    assert!(created.contains("+new\n"), "{created}");
    assert!(
        !result.output.contains("diff --git"),
        "the diff must not join the model's view"
    );
}

#[tokio::test]
async fn test_workspace_patch_omits_file_diffs_when_the_bytes_are_unchanged() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("same.txt"), "unchanged\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [
                {"op": "overwrite", "path": "same.txt", "content": "unchanged\n"}
            ]}),
        )
        .await
        .unwrap();
    // Absent, not empty: a client renders "no diff available" only for a call
    // that genuinely has none — an empty array would look like a render bug.
    assert!(result.data.unwrap().get("file_diffs").is_none());
}

#[tokio::test]
async fn test_workspace_patch_diffs_stay_inside_the_storage_bound() {
    // The transcript's persistence layer replaces a tool result's whole `data`
    // with an elision marker once the serialized payload passes
    // STEP_RESULT_DATA_CHARS. A diff big enough to cross that line would cost
    // the operator `changed_files` too, so the payload must stay under it with
    // the diff included — and the small file's diff must survive the big one's
    // appetite rather than being dropped with it.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let big_old: String = (0..300).map(|i| format!("old line {i}\n")).collect();
    let big_new: String = (0..300).map(|i| format!("new line {i}\n")).collect();
    std::fs::write(workspace.join("big.txt"), &big_old).unwrap();
    std::fs::write(workspace.join("small.txt"), "alpha\nbeta\n").unwrap();

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [
                {"op": "overwrite", "path": "big.txt", "content": big_new},
                {"op": "update", "path": "small.txt", "old_text": "beta", "new_text": "BETA"}
            ]}),
        )
        .await
        .unwrap();
    let data = result.data.unwrap();
    let serialized = serde_json::to_string(&data).unwrap();
    assert!(
        serialized.len() <= memory::storage_compaction::STEP_RESULT_DATA_CHARS,
        "payload of {} bytes would be elided wholesale",
        serialized.len()
    );
    assert!(
        data["file_diffs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diff| diff["path"] == "small.txt"),
        "the small file's diff was dropped: {}",
        data["file_diffs"]
    );
    // The payload the UI already depended on is whole either way.
    assert_eq!(data["changed_files"].as_array().unwrap().len(), 2);
    assert_eq!(data["changed_paths"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn test_workspace_patch_writes_are_atomic_with_no_temp_leftovers() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "beta", "new_text": "BETA"},
                {"op": "create", "path": "new/nested.txt", "content": "new\n"}
            ]}),
        )
        .await
        .unwrap();
    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "alpha\nBETA\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("new/nested.txt")).unwrap(),
        "new\n"
    );
    // The atomic write stages through a dot-prefixed temp file in the target
    // directory; a leftover means a failed swap leaked its staging file into
    // the workspace.
    let leftovers: Vec<_> = std::fs::read_dir(workspace)
        .unwrap()
        .chain(std::fs::read_dir(workspace.join("new")).unwrap())
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".oxagent-tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp staging files leaked into the workspace: {leftovers:?}"
    );

    #[cfg(unix)]
    {
        // An overwrite must not widen a restrictive mode: the staged file
        // adopts the original's permissions before the rename.
        use std::os::unix::fs::PermissionsExt;
        let secret = workspace.join("secret.txt");
        std::fs::write(&secret, "token\n").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut config = config::Config::default();
        config.security.approval_policy = config::ApprovalPolicy::Workspace;
        WorkspacePatchTool
            .execute(
                test_ctx_with_config(workspace.to_path_buf(), config),
                serde_json::json!({"operations": [{
                    "op": "update", "path": "secret.txt",
                    "old_text": "token", "new_text": "rotated"
                }]}),
            )
            .await
            .unwrap();
        let mode = std::fs::metadata(&secret).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "overwrite must preserve the original file mode"
        );
    }
}

#[tokio::test]
async fn test_workspace_patch_rejects_large_file_shrink() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let content = format!("{}tail\n", "x".repeat(900));
    std::fs::write(workspace.join("Cargo.toml"), &content).unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "update",
                "path": "Cargo.toml",
                "old_text": "x".repeat(900),
                "new_text": "[package]\nname = \"truncated\"\n"
            }]}),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("large-rewrite safety guard"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("Cargo.toml")).unwrap(),
        content
    );
}

#[tokio::test]
async fn test_workspace_patch_applies_sequential_operations_to_one_file() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "alpha", "new_text": "ALPHA"},
                {"op": "update", "path": "edit.txt", "old_text": "beta", "new_text": "BETA"}
            ]}),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "ALPHA\nBETA\n"
    );
}

#[tokio::test]
async fn test_workspace_patch_normalizes_line_endings() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\r\nbeta\r\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "update", "path": "edit.txt", "old_text": "beta\n", "new_text": "BETA\n"
            }]}),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "alpha\r\nBETA\r\n"
    );
}

#[tokio::test]
async fn test_workspace_patch_normalizes_unambiguous_indentation() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(
        workspace.join("edit.rs"),
        "fn main() {\n    let first = 1;\n    let second = 2;\n}\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "update", "path": "edit.rs",
                "old_text": "let first = 1;\nlet second = 2;",
                "new_text": "let first = 10;\nlet second = 20;"
            }]}),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.rs")).unwrap(),
        "fn main() {\n    let first = 10;\n    let second = 20;\n}\n"
    );
}

#[tokio::test]
async fn test_workspace_patch_rejects_ambiguous_indentation() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(
        workspace.join("edit.rs"),
        "fn first() {\n    let value = 1;\n    let other = 2;\n}\nfn second() {\n    let value = 1;\n    let other = 2;\n}\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "update", "path": "edit.rs",
                "old_text": "let value = 1;\nlet other = 2;",
                "new_text": "let value = 10;\nlet other = 20;"
            }]}),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("found 2 matches"));
}

#[tokio::test]
async fn test_workspace_patch_ambiguous_match_names_line_numbers() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(
        workspace.join("multi.rs"),
        "fn a() {\n    let x = 1;\n}\nfn b() {\n    let x = 1;\n}\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "update", "path": "multi.rs",
                "old_text": "let x = 1;",
                "new_text": "let x = 2;"
            }]}),
        )
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(message.contains("found 2 matches"), "message: {message}");
    assert!(message.contains("at line(s) 2, 5"), "message: {message}");
}

#[tokio::test]
async fn test_workspace_read_directory_explains_list_correction() {
    let dir = tempdir().unwrap();
    let error = InspectionEngine
        .execute(
            test_ctx(dir.path().to_path_buf()),
            serde_json::json!({"operation": "read", "path": "."}),
        )
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("use `glob`"),
        "unexpected error: {message}"
    );
}

#[tokio::test]
async fn test_workspace_read_out_of_range_reports_line_count() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("short.txt"), "one\ntwo\n").unwrap();
    let error = InspectionEngine
        .execute(
            test_ctx(dir.path().to_path_buf()),
            serde_json::json!({
                "operation": "read",
                "path": "short.txt",
                "start_line": 20
            }),
        )
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("total_lines=2"),
        "unexpected error: {message}"
    );
    assert!(message.contains("start_line from 1 to 2"));
}

#[tokio::test]
async fn test_workspace_patch_read_operation_explains_correct_tool() {
    let dir = tempdir().unwrap();
    let error = WorkspacePatchTool
        .execute(
            test_ctx(dir.path().to_path_buf()),
            serde_json::json!({"operation": "read", "path": "short.txt"}),
        )
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(message.contains("is mutation-only"));
    assert!(message.contains("call `read`"));
}

#[tokio::test]
async fn test_apply_patch_uses_atomic_workspace_mutation_engine() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("edit.txt"), "before\nafter\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = ApplyPatchTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config),
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: edit.txt\n@@\n-before\n+changed\n*** End Patch"
            }),
        )
        .await
        .unwrap();

    assert_eq!(result.tool_name, "apply_patch");
    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("edit.txt")).unwrap(),
        "changed\nafter\n"
    );
}

// ── Workspace Overwrite op + edit/write tools ──

#[tokio::test]
async fn test_workspace_patch_overwrite_creates_new_file() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "new/deep.txt", "content": "fresh\n"
            }]}),
        )
        .await
        .unwrap();

    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("new/deep.txt")).unwrap(),
        "fresh\n"
    );
}

#[tokio::test]
async fn f4_workspace_patch_keeps_primary_bytes_unchanged() {
    let fixture = tempdir().unwrap();
    let primary = fixture.path();
    let worktree = primary.join(".oxagent/worktrees/seat");
    std::fs::create_dir_all(&worktree).unwrap();
    let path = "notes.txt";
    let primary_bytes = b"keep these primary bytes\r\n";
    std::fs::write(primary.join(path), primary_bytes).unwrap();
    std::fs::write(worktree.join(path), b"seat content\n").unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = primary.to_path_buf();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(worktree.clone(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": path, "content": "patched seat\n"
            }]}),
        )
        .await
        .unwrap();
    assert_eq!(result.data.unwrap()["applied"], true);
    assert_eq!(
        std::fs::read(worktree.join(path)).unwrap(),
        b"patched seat\n"
    );
    assert_eq!(std::fs::read(primary.join(path)).unwrap(), primary_bytes);
}

#[cfg(unix)]
#[tokio::test]
async fn f4_a_seat_never_writes_the_primary_through_a_link() {
    // The seat lives *inside* the primary checkout, so containment that walked
    // ancestors would call the primary "inside the workspace" and let a link in
    // the seat write it. The seat is the session root; the primary is outside
    // it, however the path is spelled.
    let fixture = tempdir().unwrap();
    let primary = fixture.path();
    let worktree = primary.join(".oxagent/worktrees/seat");
    std::fs::create_dir_all(&worktree).unwrap();
    let primary_bytes = b"keep these primary bytes\r\n";
    std::fs::write(primary.join("notes.txt"), primary_bytes).unwrap();
    std::os::unix::fs::symlink(primary.join("notes.txt"), worktree.join("seat-link.txt")).unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = primary.to_path_buf();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(worktree.clone(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "seat-link.txt", "content": "through the link\n"
            }]}),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "expected outside-workspace rejection, got: {error}"
    );
    assert_eq!(
        std::fs::read(primary.join("notes.txt")).unwrap(),
        primary_bytes,
        "a rejected patch still reached the primary checkout"
    );
}

#[tokio::test]
async fn test_workspace_patch_overwrite_replaces_existing_file() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("notes.txt"), "old content\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "notes.txt", "content": "brand new\n"
            }]}),
        )
        .await
        .unwrap();

    let data = result.data.unwrap();
    assert!(data["applied"].as_bool().unwrap());
    assert!(
        data["operations"][0]
            .as_str()
            .unwrap()
            .contains("overwrite notes.txt"),
        "summary should report the rewrite: {}",
        data["operations"][0]
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("notes.txt")).unwrap(),
        "brand new\n"
    );
}

#[tokio::test]
async fn test_workspace_patch_overwrite_rejects_directory() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "sub", "content": "x"
            }]}),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("not a regular file"));
}

#[tokio::test]
async fn test_workspace_patch_overwrite_rejects_traversal() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "../escape.txt", "content": "x"
            }]}),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("traversal"));
}

#[tokio::test]
async fn test_workspace_patch_rejects_absolute_path_outside_workspace() {
    // Regression: the fixture-pollution mechanism was a
    // cell writing the source fixture. An absolute path to a file outside
    // the (cell) workspace must be rejected for every write operation, and
    // the target must stay untouched.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let outside = dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-outside-absolute.txt");
    std::fs::write(&outside, "original").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    for op in [
        serde_json::json!({"op": "overwrite", "path": outside.to_string_lossy(), "content": "escaped"}),
        serde_json::json!({"op": "update", "path": outside.to_string_lossy(), "old_text": "original", "new_text": "escaped"}),
        serde_json::json!({"op": "delete", "path": outside.to_string_lossy()}),
    ] {
        let error = WorkspacePatchTool
            .execute(
                test_ctx_with_config(workspace.to_path_buf(), config.clone()),
                serde_json::json!({"operations": [op]}),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("outside workspace"),
            "expected outside-workspace rejection, got: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "original",
            "outside file was modified by a rejected operation"
        );
    }

    // Create (nonexistent target): the nearest-existing-parent walk must
    // resolve the absolute parent outside the workspace too.
    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config.clone()),
            serde_json::json!({"operations": [{
                "op": "create",
                "path": dir.path().parent().unwrap().join("oxmark-outside-new.txt").to_string_lossy(),
                "content": "escaped"
            }]}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("outside workspace"));
    assert!(!dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-outside-new.txt")
        .exists());
    let _ = std::fs::remove_file(outside);
}

#[cfg(unix)]
#[tokio::test]
async fn test_workspace_patch_rejects_symlink_escape() {
    // A symlink INSIDE the workspace pointing at a directory outside it
    // must not let writes land outside: canonicalize resolves the link on
    // existing targets, and the nearest-existing-parent walk resolves it
    // for new ones.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let outside_dir = dir.path().parent().unwrap().join("oxmark-symlink-outside");
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("target.txt"), "original").unwrap();
    std::os::unix::fs::symlink(&outside_dir, workspace.join("escape")).unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    // Update through the link (existing target).
    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config.clone()),
            serde_json::json!({"operations": [{
                "op": "update", "path": "escape/target.txt",
                "old_text": "original", "new_text": "escaped"
            }]}),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "expected outside-workspace rejection, got: {error}"
    );

    // Create through the link (nonexistent target).
    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config.clone()),
            serde_json::json!({"operations": [{
                "op": "create", "path": "escape/new.txt", "content": "escaped"
            }]}),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "expected outside-workspace rejection, got: {error}"
    );

    assert_eq!(
        std::fs::read_to_string(outside_dir.join("target.txt")).unwrap(),
        "original"
    );
    assert!(!outside_dir.join("new.txt").exists());
    let _ = std::fs::remove_dir_all(outside_dir);
}

#[test]
fn sandbox_write_path_accepts_paths_inside_workspace() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    std::fs::write(workspace.join("sub/file.txt"), "x").unwrap();

    let resolved =
        sandbox_write_path(workspace, &[], Path::new("sub/file.txt"), true, false).unwrap();
    assert_eq!(
        resolved,
        workspace.join("sub/file.txt").canonicalize().unwrap()
    );
    // Absolute form of an inner path resolves to the same canonical target.
    let absolute =
        sandbox_write_path(workspace, &[], &workspace.join("sub/file.txt"), true, false).unwrap();
    assert_eq!(absolute, resolved);
}

#[test]
fn sandbox_write_path_rejects_absolute_path_outside_workspace() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let outside = dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-sandbox-outside.txt");
    std::fs::write(&outside, "x").unwrap();

    let error = sandbox_write_path(workspace, &[], &outside, true, false).unwrap_err();
    assert!(error.to_string().contains("outside workspace"));
    // The must_exist=false path (create/overwrite) walks the nearest
    // existing parent, which is also outside.
    let error = sandbox_write_path(workspace, &[], &outside, false, false).unwrap_err();
    assert!(error.to_string().contains("outside workspace"));
    let _ = std::fs::remove_file(outside);
}

#[test]
fn sandbox_write_path_denial_is_uniform_for_missing_outside_paths() {
    // The `benches_` thread: a tool call on an outside path that does NOT
    // exist returned "Cannot resolve path … (os error 2)" —
    // indistinguishable from a missing in-workspace file, so the model
    // concluded the file tools might accept outside paths and kept probing.
    // A missing outside path must carry the SAME "outside workspace" denial
    // as an existing one on the WRITE surface, and a missing in-workspace
    // path must read as missing (not outside).
    let dir = tempdir().unwrap();
    let workspace = dir.path();

    let missing_outside = dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-sandbox-never-created.txt");
    let error = sandbox_write_path(workspace, &[], &missing_outside, true, false).unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "missing outside path must read as the boundary: {error}"
    );
    let error = sandbox_write_path(workspace, &[], &missing_outside, false, false).unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "create-side denial must match too: {error}"
    );

    let error = sandbox_write_path(
        workspace,
        &[],
        Path::new("missing/inner/file.txt"),
        true,
        false,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("does not exist"),
        "missing in-workspace path must read as missing, not outside: {error}"
    );
}

#[cfg(unix)]
#[test]
fn sandbox_write_path_rejects_symlink_escape() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let outside_dir = dir.path().parent().unwrap().join("oxmark-sandbox-link-out");
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("target.txt"), "x").unwrap();
    std::os::unix::fs::symlink(&outside_dir, workspace.join("escape")).unwrap();

    // Existing target through the link.
    let error = sandbox_write_path(workspace, &[], Path::new("escape/target.txt"), true, false)
        .unwrap_err();
    assert!(error.to_string().contains("outside workspace"));
    // New target through the link (nearest-existing-parent walk).
    let error =
        sandbox_write_path(workspace, &[], Path::new("escape/new.txt"), false, false).unwrap_err();
    assert!(error.to_string().contains("outside workspace"));
    let _ = std::fs::remove_dir_all(outside_dir);
}

#[test]
fn sandbox_read_path_succeeds_outside_workspace() {
    // Reads are free: an existing file anywhere on disk resolves to its
    // canonical path. This is the industry-norm posture the plan ships.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let outside_dir = tempdir().unwrap();
    let outside = outside_dir.path().join("reference.rs");
    std::fs::write(&outside, "fn main() {}\n").unwrap();

    let resolved = sandbox_read_path(workspace, &outside, true).unwrap();
    assert_eq!(resolved, outside.canonicalize().unwrap());
}

#[test]
fn sandbox_read_path_still_rejects_parent_dir_traversal() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let error = sandbox_read_path(workspace, Path::new("../escape.txt"), true).unwrap_err();
    assert!(
        error.to_string().contains("traversal"),
        "traversal guard must hold on reads: {error}"
    );
}

#[test]
fn sandbox_read_path_missing_outside_is_a_plain_miss() {
    // An outside miss is an ordinary miss: reads are free, so the uniform
    // "outside workspace" boundary dialect has nothing to protect on the
    // read surface — the honest answer is a plain does-not-exist.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let missing_outside = dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-read-never-created.txt");
    let error = sandbox_read_path(workspace, &missing_outside, true).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("does not exist"),
        "outside miss must read as missing: {message}"
    );
    assert!(
        !message.contains("outside workspace") && !message.contains("in workspace"),
        "a plain miss must not claim a boundary: {message}"
    );
}

#[test]
fn masked_state_denial_denies_existing_and_missing_paths_inside_the_mask_set() {
    // The masked set is the explicit boundary now that reads are free and
    // writes lift under full access: config dir (`secrets.json`, gateway
    // token), home state (`memory.db`). Deny both an existing target and a
    // missing target whose nearest existing ancestor sits inside the set — a
    // bad spelling inside a masked dir must read as masked, not as an
    // ordinary miss. The dialect names the refused disposition.
    let dir = tempdir().unwrap();
    let mask = dir.path().join("state");
    std::fs::create_dir_all(mask.join("deep")).unwrap();
    std::fs::write(mask.join("secrets.json"), "{}").unwrap();
    let masks = vec![mask.canonicalize().unwrap()];

    let existing = dir.path().join("state/secrets.json");
    let error = masked_state_denial(
        &masks,
        &existing,
        Path::new("state/secrets.json"),
        "readable",
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("masked") && error.to_string().contains("not readable"),
        "existing masked file must be denied: {error}"
    );

    let missing = dir.path().join("state/deep/missing.db");
    let error = masked_state_denial(
        &masks,
        &missing,
        Path::new("state/deep/missing.db"),
        "writable",
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("not writable"),
        "write disposition names the refused action: {error}"
    );

    let outside = dir.path().join("workspace-file.txt");
    std::fs::write(&outside, "x").unwrap();
    masked_state_denial(
        &masks,
        &outside,
        Path::new("workspace-file.txt"),
        "readable",
    )
    .unwrap();
}

#[tokio::test]
async fn read_tool_reports_masked_denial_for_state_paths_outside_workspace() {
    // Tool-level proof of the masked boundary: a `read` of a file that sits
    // under a masked dir (seam-fed) surfaces the masked denial, while the
    // same file outside the mask set reads fine. Uses the twin resolver so
    // the mask set is test-deterministic (the real set depends on host
    // config/home state).
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mask = dir.path().join("operator-state");
    std::fs::create_dir_all(&mask).unwrap();
    std::fs::write(mask.join("gateway-token"), "t").unwrap();
    std::fs::write(workspace.join("inner.txt"), "x").unwrap();
    let masks = vec![mask.canonicalize().unwrap()];

    let error = sandbox_read_path_with_masks(&workspace, &mask.join("gateway-token"), true, &masks)
        .unwrap_err();
    assert!(
        error.to_string().contains("masked"),
        "masked read must be denied: {error}"
    );
    let resolved =
        sandbox_read_path_with_masks(&workspace, &workspace.join("inner.txt"), true, &masks)
            .unwrap();
    assert_eq!(
        resolved,
        workspace.join("inner.txt").canonicalize().unwrap()
    );
}

#[test]
fn full_access_read_grants_open_the_config_dir_but_never_credentials() {
    // The policy seam: the same masked dir yields different verdicts by grant
    // set. Full access grants the config dir's own files (config.toml, the
    // logs) and nothing else — `secrets.json` and the gateway token stay
    // masked, and a run without the grant (every non-full-access rung) cannot
    // read the config either.
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let config_dir = dir.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("config.toml"), "port = 18789").unwrap();
    std::fs::write(config_dir.join("secrets.json"), "{}").unwrap();
    std::fs::write(config_dir.join("gateway-token"), "t").unwrap();

    let masks = vec![config_dir.canonicalize().unwrap()];
    let grants = vec![config_dir.join("config.toml").canonicalize().unwrap()];

    let config_toml = config_dir.join("config.toml");
    let granted = sandbox_read_path_with_policy(&workspace, &config_toml, true, &masks, &grants)
        .expect("full access reads its own config");
    assert_eq!(granted, config_toml.canonicalize().unwrap());

    for denied in ["secrets.json", "gateway-token"] {
        let error = sandbox_read_path_with_policy(
            &workspace,
            &config_dir.join(denied),
            true,
            &masks,
            &grants,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("masked"),
            "{denied} must stay masked under full access: {error}"
        );
    }

    // No grant set: the default rung still refuses the config file.
    let error = sandbox_read_path_with_masks(&workspace, &config_toml, true, &masks).unwrap_err();
    assert!(
        error.to_string().contains("masked"),
        "confined rungs keep the config dir masked: {error}"
    );
}

#[tokio::test]
async fn test_workspace_patch_overwrite_enforces_size_cap() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("big.txt"), "x").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let oversized = "x".repeat(1_000_001);
    let error = WorkspacePatchTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({"operations": [{
                "op": "overwrite", "path": "big.txt", "content": oversized
            }]}),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("exceeds"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("big.txt")).unwrap(),
        "x"
    );
}

#[tokio::test]
async fn test_edit_tool_delegates_exact_string_replacement() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = EditTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({
                "path": "edit.txt",
                "old_string": "beta",
                "new_string": "BETA"
            }),
        )
        .await
        .unwrap();

    assert_eq!(result.tool_name, "edit");
    assert!(
        result.output.starts_with("Edit applied:"),
        "output should carry the applied line: {}",
        result.output
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("edit.txt")).unwrap(),
        "alpha\nBETA\ngamma\n"
    );
}

#[tokio::test]
async fn test_edit_tool_success_reminds_reread() {
    // The corpus's top edit-failure class is stale-read: the model edits a
    // file, then sends a second edit with old_string from the pre-edit
    // content. The success result must remind it to re-read first.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = EditTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({
                "path": "edit.txt",
                "old_string": "beta",
                "new_string": "BETA"
            }),
        )
        .await
        .unwrap();

    assert!(
        result
            .output
            .contains("Re-read the file before the next edit"),
        "success result should carry the re-read reminder: {}",
        result.output
    );
}

#[tokio::test]
async fn test_edit_tool_requires_unique_match_without_replace_all() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("dup.txt"), "value\nvalue\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = EditTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({
                "path": "dup.txt",
                "old_string": "value",
                "new_string": "changed"
            }),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("found 2 matches"));
}

#[tokio::test]
async fn test_edit_tool_replace_all_handles_duplicates() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("dup.txt"), "value\nvalue\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let result = EditTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({
                "path": "dup.txt",
                "old_string": "value",
                "new_string": "changed",
                "replace_all": true
            }),
        )
        .await
        .unwrap();

    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("dup.txt")).unwrap(),
        "changed\nchanged\n"
    );
}

#[tokio::test]
async fn test_edit_tool_not_found_message_points_at_read() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("edit.txt"), "alpha\nbeta\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;

    let error = EditTool
        .execute(
            test_ctx_with_config(workspace.to_path_buf(), config),
            serde_json::json!({
                "path": "edit.txt",
                "old_string": "never here",
                "new_string": "changed"
            }),
        )
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(message.contains("not found"));
    assert!(message.contains("Re-read the file with `read`"));
}

#[tokio::test]
async fn test_edit_tool_rejects_empty_old_string() {
    let dir = tempdir().unwrap();
    let error = EditTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config::Config::default()),
            serde_json::json!({"path": "edit.txt", "old_string": "", "new_string": "x"}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("non-empty old_string"));
}

#[tokio::test]
async fn f14_identical_edit_reports_no_change() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("edit.txt");
    std::fs::write(&file, "alpha\n").unwrap();
    let result = EditTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config::Config::default()),
            serde_json::json!({"path": "edit.txt", "old_string": "alpha", "new_string": "alpha"}),
        )
        .await
        .unwrap();
    assert!(result.error.is_none());
    assert!(result.output.contains("No change"), "{}", result.output);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "alpha\n");
}

#[tokio::test]
async fn f14_edit_uses_unique_normalized_whole_lines() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("edit.txt");
    std::fs::write(&file, "alpha\nbeta-suffix\nseparator\nalpha\nbeta  \n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    EditTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config),
            serde_json::json!({"path": "edit.txt", "old_string": "alpha\nbeta", "new_string": "new\ntext"}),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "alpha\nbeta-suffix\nseparator\nnew\ntext\n"
    );
}

#[tokio::test]
async fn f14_ambiguous_normalized_edit_reports_match_lines() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("edit.txt");
    let original = "header\r\nalpha  \r\nbeta\r\nseparator\r\nalpha  \r\nbeta\r\n";
    std::fs::write(&file, original).unwrap();
    let error = EditTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config::Config::default()),
            serde_json::json!({"path": "edit.txt", "old_string": "alpha  \nbeta", "new_string": "new\ntext"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("2 matches at line(s) 2, 5"), "{error}");
    assert_eq!(std::fs::read_to_string(file).unwrap(), original);
}

#[tokio::test]
async fn f14_malformed_patch_names_invalid_params() {
    let dir = tempdir().unwrap();
    let error = ApplyPatchTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config::Config::default()),
            serde_json::json!({"patch": "*** Add File: new.txt\n+hi\n*** End Patch"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Invalid params for apply_patch:"), "{error}");
    assert!(error.contains("*** Begin Patch"), "{error}");
    assert!(!dir.path().join("new.txt").exists());
}

#[tokio::test]
async fn f14_write_names_blocking_parent_file() {
    let dir = tempdir().unwrap();
    let parent = dir.path().join("existing.txt");
    std::fs::write(&parent, "keep").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let error = WriteTool
        .execute(
            test_ctx_with_config(dir.path().to_path_buf(), config),
            serde_json::json!({"path": "existing.txt/nested/new.txt", "content": "new"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("existing.txt/nested/new.txt"), "{error}");
    assert!(
        error.contains("'existing.txt' is not a directory"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(parent).unwrap(), "keep");
}

#[tokio::test]
async fn test_write_tool_creates_and_overwrites() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("existing.txt"), "old\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = || test_ctx_with_config(workspace.to_path_buf(), config.clone());

    // Create a brand-new file.
    let created = WriteTool
        .execute(
            ctx(),
            serde_json::json!({"path": "fresh.txt", "content": "new file\n"}),
        )
        .await
        .unwrap();
    assert_eq!(created.tool_name, "write");
    assert!(created.output.starts_with("Wrote:"), "{}", created.output);
    assert_eq!(
        std::fs::read_to_string(workspace.join("fresh.txt")).unwrap(),
        "new file\n"
    );

    // Overwrite an existing file — the semantic `write` (not `create`) adds.
    let overwritten = WriteTool
        .execute(
            ctx(),
            serde_json::json!({"path": "existing.txt", "content": "replaced\n"}),
        )
        .await
        .unwrap();
    assert!(
        overwritten.output.starts_with("Wrote:"),
        "{}",
        overwritten.output
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("existing.txt")).unwrap(),
        "replaced\n"
    );
}

// ── Process Exec ──

#[tokio::test]
async fn test_process_exec() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approved_command_prefixes = vec!["echo".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["test"]}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("test"),
        "policy-approved echo failed: {}",
        result.output
    );
}

#[tokio::test]
async fn test_process_exec_persists_exit_evidence() {
    // A silent success (`node --check`, an existence probe) needs visible
    // evidence: the structured
    // data payload must carry the exit code so a click shows "exited 0 — no
    // output" instead of an empty cell.
    let dir = tempdir().unwrap();

    let quiet_ctx = {
        let mut c = config::Config::default();
        c.security.approved_command_prefixes = vec!["sleep".to_string()];
        test_ctx_with_config(dir.path().to_path_buf(), c)
    };
    let quiet = ProcessExecTool
        .execute(
            quiet_ctx,
            serde_json::json!({"command": "sleep", "args": ["0"]}),
        )
        .await
        .unwrap();
    assert!(quiet.error.is_none(), "a no-op sleep must succeed");
    let data = quiet.data.expect("silent success must carry exit evidence");
    assert_eq!(data["exit_code"], 0);
    assert_eq!(data["success"], true);
    assert!(data["duration_ms"].is_u64(), "duration_ms must be numeric");

    let failing_ctx = {
        let mut c = config::Config::default();
        c.security.approved_command_prefixes = vec!["ls".to_string()];
        test_ctx_with_config(dir.path().to_path_buf(), c)
    };
    let failing = ProcessExecTool
        .execute(
            failing_ctx,
            serde_json::json!({"command": "ls", "args": ["absent-path-zz"]}),
        )
        .await
        .unwrap();
    assert!(
        failing.error.is_some(),
        "a missing path must report failure"
    );
    let data = failing.data.expect("failure must carry exit evidence");
    assert_ne!(data["exit_code"], 0);
    assert_eq!(data["success"], false);
}

#[tokio::test]
async fn test_process_exec_timeout() {
    // `sleep 30` with a 1s timeout proves the tool aborts at the deadline and
    // that the deadline kills the child: the call returns near the deadline
    // instead of awaiting the sleep's natural exit, and no detached child
    // survives the call (the old tokio-timeout-around-spawn_blocking shape
    // detached the blocking task and leaked both).
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approved_command_prefixes = vec!["sleep".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    let started = std::time::Instant::now();
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "sleep", "args": ["30"], "timeout_seconds": 1}),
        )
        .await;
    assert!(result.is_err());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "the deadline must kill the child, not await its natural exit (took {:?})",
        started.elapsed()
    );
}

#[test]
#[cfg(unix)]
fn timed_command_captures_completed_output() {
    let mut command = Command::new("echo");
    command
        .arg("oxmark-timed-ok")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    match run_command_timed(command, "echo", Duration::from_secs(10)).unwrap() {
        TimedOutput::Completed(output) => {
            assert!(output.status.success());
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("oxmark-timed-ok"),
                "stdout must be captured: {:?}",
                output.stdout
            );
        }
        TimedOutput::TimedOut => panic!("echo must complete well inside the deadline"),
    }
}

#[test]
#[cfg(unix)]
fn timed_command_kills_the_child_at_the_deadline() {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg("sleep 30")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let started = std::time::Instant::now();
    let outcome = run_command_timed(command, "sh", Duration::from_secs(1)).unwrap();
    assert!(matches!(outcome, TimedOutput::TimedOut));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the deadline must kill, not await the child (took {:?})",
        started.elapsed()
    );
}

#[test]
#[cfg(unix)]
fn timed_command_kills_the_process_group() {
    // The shell backgrounds a sleep — a grandchild holding the pipe write
    // ends — and blocks on `wait`. The deadline kill must take the whole
    // process group down: a surviving grandchild is exactly the leak class
    // that exhausted the gateway's file descriptors.
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let script = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&script)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let outcome = run_command_timed(command, "sh", Duration::from_secs(1)).unwrap();
    assert!(matches!(outcome, TimedOutput::TimedOut));
    let grandchild: i32 = std::fs::read_to_string(&pid_file)
        .expect("the shell must have recorded the grandchild pid")
        .trim()
        .parse()
        .expect("pid file holds an integer");
    // Poll briefly for the SIGKILL to land, then require the grandchild gone.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let alive = unsafe { libc::kill(grandchild, 0) } == 0;
        if !alive {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild {grandchild} survived the process-group kill"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[cfg(unix)]
fn timed_command_forces_the_drain_when_a_descendant_holds_the_pipe() {
    // The shape: the command exits cleanly but a backgrounded
    // descendant inherits the pipe write end (`nohup server > log … &` forks
    // a subshell whose own stdout is still the pipe). The deadline only
    // guards the child's wait, so the drain must force EOF itself — an
    // unbounded join held the tool call, the run, and the sandbox-execution
    // lock past any deadline.
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("holder.pid");
    let script = format!(
        "sleep 30 & echo $! > {}; printf drained",
        pid_file.display()
    );
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&script)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let started = std::time::Instant::now();
    let outcome = run_command_timed(command, "sh", Duration::from_secs(2)).unwrap();
    assert!(
        matches!(outcome, TimedOutput::Completed(_)),
        "the child exited cleanly — only the drain was held, so the call completes"
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "the drain must force EOF at the deadline, not await the holder (took {:?})",
        started.elapsed()
    );
    match outcome {
        TimedOutput::Completed(output) => assert!(
            String::from_utf8_lossy(&output.stdout).contains("drained"),
            "bytes written before the hold must be captured: {:?}",
            output.stdout
        ),
        TimedOutput::TimedOut => unreachable!("checked above"),
    }
    // The forced kill takes the pipe holder down too — it must not leak.
    let holder: i32 = std::fs::read_to_string(&pid_file)
        .expect("the shell must have recorded the holder pid")
        .trim()
        .parse()
        .expect("pid file holds an integer");
    let gone_by = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if unsafe { libc::kill(holder, 0) } != 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < gone_by,
            "pipe holder {holder} survived the forced drain kill"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[cfg(unix)]
fn timed_command_leaves_a_daemon_that_holds_no_pipe_alone() {
    // A backgrounded descendant that redirects its own output holds no pipe
    // write end: EOF is natural at child exit, the call completes without
    // the forced kill, and the daemon outlives the call untouched.
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("daemon.pid");
    let script = format!(
        "sleep 20 >/dev/null 2>&1 & echo $! > {}; echo natural-eof",
        pid_file.display()
    );
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&script)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let started = std::time::Instant::now();
    let outcome = run_command_timed(command, "sh", Duration::from_secs(10)).unwrap();
    match outcome {
        TimedOutput::Completed(output) => assert!(
            String::from_utf8_lossy(&output.stdout).contains("natural-eof"),
            "the natural drain must capture output: {:?}",
            output.stdout
        ),
        TimedOutput::TimedOut => panic!("EOF was natural — the deadline must not fire"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the call must return at child exit, not at the deadline (took {:?})",
        started.elapsed()
    );
    let daemon: i32 = std::fs::read_to_string(&pid_file)
        .expect("the shell must have recorded the daemon pid")
        .trim()
        .parse()
        .expect("pid file holds an integer");
    // The drain must leave a pipe-less descendant ALIVE: the wait is for
    // something that must not happen, and the assertion below is the check.
    // negative-wait: no event exists for "the child was not killed".
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        unsafe { libc::kill(daemon, 0) } == 0,
        "a descendant holding no pipe must not be killed by the drain"
    );
    unsafe {
        libc::kill(daemon, libc::SIGKILL);
    }
}

#[tokio::test]
async fn test_process_exec_blocked_command() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "rm"}))
        .await;
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("safe allowlist"), "unexpected error: {}", msg);
}

#[tokio::test]
async fn test_process_exec_requires_approval_in_review_mode() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["test"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("requires approval"),
        "unexpected error: {}",
        msg
    );
    assert!(msg.contains("echo test"), "unexpected error: {}", msg);
}

#[tokio::test]
async fn test_process_exec_allows_approved_prefix_in_review_mode() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.approved_command_prefixes = vec!["echo".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["test"]}),
        )
        .await
        .unwrap();

    assert!(result.output.contains("test"));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_profile_denies_workspace_writes_explicitly_unless_read_write() {
    // A read-only workspace needs a POSITIVE deny, not the absence of a write
    // grant: `(deny default)` stops protecting a subtree the moment an
    // ancestor carries a write grant, and the Darwin temp/cache rule is a
    // `file-write* (subpath …)` that reaches every `tempfile::tempdir()` on
    // macOS. With only a read grant there, plan mode's clamp does not apply to
    // such a workspace — the write lands. Both path spellings are denied, or
    // the `/var` → `/private/var` twin walks straight past the rule.
    let dir = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    let workspace = super::escape_sandbox_value(dir.path());

    let read_only = super::build_macos_sandbox_profile(
        dir.path(),
        super::WorkspaceAccess::ReadOnly,
        scratch.path(),
        &[],
        &[],
        false,
    );
    assert!(
        read_only.contains(&format!("(deny file-write* (subpath \"{workspace}\"))")),
        "a read-only workspace must carry an explicit write deny: {read_only}"
    );
    assert!(
        read_only.contains(&format!("(deny file-write* (literal \"{workspace}\"))")),
        "the deny must cover the literal too: {read_only}"
    );
    assert!(
        read_only.contains(&format!("(allow file-read* (subpath \"{workspace}\"))")),
        "a read-only workspace must still be readable: {read_only}"
    );

    // The read-write rung grants instead of denying — an explicit deny there
    // would forbid the very writes it is meant to permit.
    let read_write = super::build_macos_sandbox_profile(
        dir.path(),
        super::WorkspaceAccess::ReadWrite,
        scratch.path(),
        &[],
        &[],
        false,
    );
    assert!(
        read_write.contains(&format!("(allow file-write* (subpath \"{workspace}\"))")),
        "a read-write workspace must carry the write grant: {read_write}"
    );
    assert!(
        !read_write.contains(&format!("(deny file-write* (subpath \"{workspace}\"))")),
        "a read-write workspace must not also carry a write deny: {read_write}"
    );
}

#[tokio::test]
async fn test_process_exec_read_only_policy_rule_skips_approval_floater() {
    // F5 regression (e2e audit): under approval_policy = "prompt", a
    // command matching a command_policy rule with read-only workspace
    // access must run WITHOUT the broker floater. The operator already
    // authorized the command shape in the rule, and the sandbox mounts
    // the workspace read-only for it — prompting on every `git status`
    // dominated a whole session's wall-clock in the audit. Read-write
    // rules still prompt (covered by the sibling test below).
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["policy-read-ok"]}),
        )
        .await
        .unwrap();

    assert!(result.output.contains("policy-read-ok"));
}

#[tokio::test]
async fn test_process_exec_read_write_policy_rule_still_prompts() {
    // The flip side of the F5 fix: a read-write policy rule can mutate the
    // workspace, so under "prompt" it must still mint a broker approval.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["should-prompt"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("requires approval"),
        "read-write rule must still prompt under prompt policy: {msg}"
    );
}

#[tokio::test]
async fn test_process_exec_denied_prefix_wins_even_when_wrapped_or_approved() {
    let dir = tempdir().unwrap();
    for policy in [
        config::ApprovalPolicy::Workspace,
        config::ApprovalPolicy::Unattended,
    ] {
        let mut config = config::Config::default();
        config.security.approval_policy = policy;
        config.security.approved_command_prefixes = vec!["echo".into()];
        config.security.denied_command_prefixes = vec!["echo no".into()];
        let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
        ctx.approved_command_prefixes.push("env".into());
        let error = ProcessExecTool
            .execute(
                ctx,
                serde_json::json!({
                    "command": "env", "args": ["DEBUG=1", "echo", "no", "thanks"]
                }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("operator's deny list"));
    }
}

#[tokio::test]
async fn test_process_exec_unmatched_policy_command_reaches_the_approval_gate() {
    // Under `prompt` approvals, `gh --version` / `git
    // remote -v` hard-failed at the command-policy wall with no floater to
    // click Allow on — the only in-app escape was the Full Access bypass.
    // An unmatched command must fall through to the approval gate and let
    // the operator decide. With no broker wired, the gate's "requires
    // approval" error is the observable proof the command got there.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.approved_command_prefixes = vec!["gh --version".into()];
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "gh", "args": ["--version"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("requires approval"),
        "unmatched command must reach the approval gate under prompt: {msg}"
    );
    assert!(
        !msg.contains("not allowed by the task command policy"),
        "the policy wall must not preempt the floater: {msg}"
    );
}

#[tokio::test]
async fn test_process_exec_unmatched_policy_command_stays_denied_under_unattended() {
    // The F1 fallthrough is human-in-the-loop only: under unattended nobody
    // is watching, so the policy stays the sole gate and the unmatched
    // command keeps its non-retryable denial (benchmark/scoped runs force
    // unattended, which keeps their surface unchanged).
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "gh", "args": ["--version"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not allowed by the task command policy"),
        "unattended keeps the hard policy denial: {msg}"
    );
}

#[tokio::test]
async fn test_process_exec_shell_wrapper_denial_names_the_wrapper_trap() {
    // `sh -c 'git log --oneline -30'` is
    // hard-denied under unattended with "add the command under
    // [[security.command_policy]]" as the only guidance — pointing at the
    // one fix that cannot work, since a shell rule would allow arbitrary
    // scripts and no such rule can exist. The denial must name the actual
    // trap: the wrapper hides the executable from the prefix match, and
    // calling the executable directly is the sanctioned alternative.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "git",
            ["log"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "sh", "args": ["-c", "git log --oneline -30"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not allowed by the task command policy"),
        "the base denial stays: {msg}"
    );
    assert!(
        msg.contains("wrapped in `sh -c`"),
        "the steer must name the wrapper trap: {msg}"
    );
}

#[tokio::test]
async fn test_process_exec_plain_denial_carries_no_wrapper_steer() {
    // The steer is wrapper-specific: an unmatched plain executable keeps the
    // generic guidance, so the suffix keeps its signal instead of training
    // the model to skip it.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "gh", "args": ["--version"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("not allowed by the task command policy"));
    assert!(
        !msg.contains("wrapped in"),
        "no wrapper steer on a plain denial: {msg}"
    );
}

#[tokio::test]
async fn test_process_exec_operator_approved_fallthrough_runs_sandboxed() {
    // The happy path of the F1 fallthrough: the operator clicks Allow on the
    // floater and the command runs through the guarded policy path (sandboxed
    // read-write workspace), not the host.
    #[derive(Debug)]
    struct ApprovingBroker;
    #[async_trait::async_trait]
    impl ToolApprovalBroker for ApprovingBroker {
        async fn request_command_approval(
            &self,
            mut approval: shared::types::AgentCommandApproval,
        ) -> shared::error::Result<shared::types::AgentCommandApproval> {
            approval.status = shared::types::AgentCommandApprovalStatus::Approved;
            Ok(approval)
        }
    }

    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.approval_broker = Some(Arc::new(ApprovingBroker));
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["approved-via-floater"]}),
        )
        .await
        .unwrap();

    assert!(
        result.output.contains("approved-via-floater"),
        "operator-approved command must run: {}",
        result.output
    );
}

/// An approving broker that records the pending row it saw, so tests can
/// assert what the approval gate was actually asked to price.
#[derive(Debug)]
struct RecordingBroker(std::sync::Mutex<Option<shared::types::AgentCommandApproval>>);
#[async_trait::async_trait]
impl ToolApprovalBroker for RecordingBroker {
    async fn request_command_approval(
        &self,
        mut approval: shared::types::AgentCommandApproval,
    ) -> shared::error::Result<shared::types::AgentCommandApproval> {
        approval.status = shared::types::AgentCommandApprovalStatus::Approved;
        *self.0.lock().unwrap() = Some(approval.clone());
        Ok(approval)
    }
}

#[tokio::test]
async fn network_escalation_floats_under_prompt_and_runs_with_connectivity() {
    // The voxelcraft fix: `npm install` sat on a matched rule with
    // `network = false` and died on DNS with no in-tool way to ask for
    // connectivity. The explicit `network: true` request must float (the raw
    // arguments ride the approval so the floater can badge it) and, once
    // approved, run with the network column on — proven here with a loopback
    // bind, which the no-network sandbox denies.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.extra_child_path_dirs = sandbox_interpreter_path_dirs();
    if config.security.extra_child_path_dirs.is_empty() {
        eprintln!("skipping: no system python3 for the sandboxed child");
        return;
    }
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    let broker = Arc::new(RecordingBroker(std::sync::Mutex::new(None)));
    ctx.approval_broker = Some(Arc::clone(&broker) as _);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            60,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "python3",
                "args": ["-c", "import socket; s = socket.socket(); s.bind(('127.0.0.1', 0)); print('BOUND', s.getsockname())"],
                "network": true
            }),
        )
        .await
        .unwrap();

    assert!(
        result.output.contains("BOUND"),
        "escalated command must run with connectivity: {}",
        result.output
    );
    assert_eq!(
        result
            .data
            .as_ref()
            .and_then(|data| data.get("network_escalated")),
        Some(&serde_json::json!(true)),
        "the escalation must be visible in the structured result"
    );
    let approval = broker.0.lock().unwrap().clone().expect("floater fired");
    assert!(
        approval.reason.contains("grants network access"),
        "the approval must name the network grant: {}",
        approval.reason
    );
    let arguments = approval
        .arguments_json
        .expect("raw arguments ride the approval");
    assert!(
        arguments.contains("\"network\":true"),
        "arguments json must carry the escalation for the desktop badge: {arguments}"
    );
}

#[tokio::test]
async fn network_escalation_is_denied_under_unattended_confined_runs() {
    // An unwatched run never widens its own policy — the same invariant as
    // the unmatched-command fallthrough — so the ask names the operator's
    // real escape hatches instead of pretending the sandbox relents.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            60,
        ),
    ]));

    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "python3",
                "args": ["-c", "print('nope')"],
                "network": true
            }),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("unattended"), "{error}");
    assert!(error.contains("network = true"), "{error}");
}

#[tokio::test]
async fn network_escalation_is_denied_for_read_only_rules() {
    // Read-only rules are inspection commands; they never need connectivity,
    // so the escalation is a shape error naming the policy fix, not a float.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "cat",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "cat", "args": ["file.txt"], "network": true}),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("read-only policy rule"), "{error}");
    assert!(error.contains("network = true"), "{error}");
}

#[tokio::test]
async fn network_escalation_requires_enabled_network_policy() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.network_policy.enabled = false;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "cat", "args": [], "network": true}),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("network_policy.enabled = false"), "{error}");
}

#[tokio::test]
async fn full_access_treats_network_true_as_a_no_op_not_a_denial() {
    // Full Access runs the host path unsandboxed, so its commands already have
    // the network. Asking for it explicitly must not trip the operator's dial
    // check — the live complaint: `network: true` inside Full Access failed
    // with "the operator has disabled network access for agent commands" while
    // the same command without the flag ran with network.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.network_policy.enabled = false;
    let ctx = full_access_ctx(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["ok"], "network": true}),
        )
        .await
        .expect("Full Access already has the network — the ask is a no-op");
    assert!(result.output.contains("ok"), "{}", result.output);
}

#[tokio::test]
async fn network_escalation_floats_even_when_a_prefix_grant_covers_the_command() {
    // The same invariant the full-access audit test pins, extended to network:
    // a prefix grant covers a command's file effects, never its externally
    // visible ones — connectivity is priced on the floater every time. The
    // frictionless path is a policy rule with `network = true`, not a grant.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.approved_command_prefixes = vec!["python3".to_string()];
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            60,
        ),
    ]));

    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "python3",
                "args": ["-c", "print('x')"],
                "network": true
            }),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("requires approval"), "{error}");
    assert!(error.contains("grants network access"), "{error}");
}

fn full_access_ctx(workspace: std::path::PathBuf, config: config::Config) -> ToolContext {
    let mut ctx = test_ctx_with_config(workspace, config);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
    ctx
}

#[tokio::test]
async fn test_process_exec_full_access_landing_floats_the_land_gate() {
    // the documented "Part 2": under the Full Access
    // composition a `git commit` pauses on the approval floater even though
    // every other shell command auto-runs — the operator decides when work
    // lands. With no broker wired, the gate's "requires approval" error
    // proves the commit did not slip through.
    let dir = tempdir().unwrap();
    let config = config::Config::default();
    let ctx = full_access_ctx(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "git", "args": ["commit", "-m", "unrequested"]}),
        )
        .await;

    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("land gate"),
        "commit must hit the land gate: {msg}"
    );
    assert!(msg.contains("requires approval"), "{msg}");
}

#[tokio::test]
async fn test_process_exec_full_access_landing_gate_covers_push_and_tag() {
    for landing in [vec!["push"], vec!["tag", "v1"]] {
        let dir = tempdir().unwrap();
        let ctx = full_access_ctx(dir.path().to_path_buf(), config::Config::default());
        let result = ProcessExecTool
            .execute(ctx, serde_json::json!({"command": "git", "args": landing}))
            .await;
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("land gate"),
            "git {landing:?} must hit the land gate: {msg}"
        );
    }
}

#[tokio::test]
async fn test_process_exec_full_access_landing_config_opt_out_runs() {
    // `allow_full_access_land = true` restores fully-automatic landing: the
    // gate stands down and the command proceeds (it then fails at git level
    // — no repo here — which is the command's own business, not the gate's).
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.allow_full_access_land = true;
    let ctx = full_access_ctx(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "git", "args": ["commit", "-m", "auto-landed"]}),
        )
        .await
        .unwrap();

    assert!(
        !result.output.contains("land gate") && result.error.is_some(),
        "flagged-off gate must not block: {:?}",
        result.error
    );
}

#[tokio::test]
async fn test_process_exec_full_access_landing_session_grant_short_circuits() {
    // The per-session opt-out is the floater's own "Always allow": a session
    // grant on the command shape covers later commits without disabling the
    // gate for everything else.
    let dir = tempdir().unwrap();
    let mut ctx = full_access_ctx(dir.path().to_path_buf(), config::Config::default());
    ctx.approved_command_prefixes = vec!["git commit -m *".to_string()];

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "git", "args": ["commit", "-m", "granted"]}),
        )
        .await
        .unwrap();

    assert!(
        result.error.is_some(),
        "granted commit proceeds past the gate (git then fails on no repo): {:?}",
        result.error
    );
}

#[tokio::test]
async fn test_process_exec_plain_unattended_landing_is_ungated() {
    // The gate is Full-Access-scoped on purpose: plain `unattended` (sandboxed
    // shell, benchmark cells, swarm children on their worktrees) keeps
    // today's behavior, and `git status` was never a landing.
    for (command, args) in [
        ("git", vec!["status".to_string()]),
        ("git", vec!["branch".to_string()]),
    ] {
        let dir = tempdir().unwrap();
        let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
        ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
        let result = ProcessExecTool
            .execute(ctx, serde_json::json!({"command": command, "args": args}))
            .await;
        assert!(
            result.is_ok(),
            "non-full-access unattended {command} must not gate: {:?}",
            result.err()
        );
    }
}

#[tokio::test]
async fn test_process_exec_git_commit_stamps_commit_evidence() {
    // Visibility half of F10: a successful `git commit` stamps the landing
    // (sha + subject) into the structured data, the same way patch tools
    // stamp changed_paths, so the run summary can carry "committed …".
    let repo = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_AUTHOR_NAME", "OxMark Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "OxMark Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "demo\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "base"]);

    std::fs::write(repo.path().join("README.md"), "demo changed\n").unwrap();

    let mut config = config::Config::default();
    config.security.allow_full_access_land = true;
    let ctx = full_access_ctx(repo.path().to_path_buf(), config);
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "git", "args": ["commit", "-am", "Stamp me"]}),
        )
        .await
        .unwrap();

    let commit = result
        .data
        .as_ref()
        .and_then(|data| data.get("commit"))
        .expect("successful git commit must stamp commit evidence");
    assert!(commit["sha"].as_str().is_some_and(|s| s.len() >= 7));
    assert_eq!(commit["subject"], "Stamp me");
}

/// Policy *execution* path — rides the Seatbelt rung; the Linux siblings of
/// these tests live next to the containment proof below.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_policy_splits_compound_command_string() {
    // Models routinely pass the whole command line in `command` (e.g.
    // "uv run python -m src.main") because that's what the task prompt
    // tells them to "run". The policy matcher compares only the first
    // token against `executable`, so without splitting this would fail
    // with "not allowed by the task command policy" even though a rule
    // for the executable exists. Normalization splits on whitespace so
    // both calling conventions work.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            ["from-policy"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    // Whole command line in `command`, no separate args — must still match
    // the `echo` + `["from-policy"]` rule.
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo from-policy hello"}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("from-policy"),
        "compound command must be split so the policy rule matches: {}",
        result.output
    );
    assert!(result.output.contains("hello"));
}

/// Policy *execution* path — rides the Seatbelt rung; the Linux siblings of
/// these tests live next to the containment proof below.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_policy_trims_trailing_whitespace() {
    // A trailing space in the model's command string must not break policy
    // matching. Before normalization, "echo from-policy " (note the space)
    // never matched an `echo` rule because the whole string was compared.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            ["x"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "echo x  "}))
        .await
        .unwrap();
    assert!(result.output.contains('x'));
}

#[tokio::test]
async fn test_process_exec_allows_runtime_approved_prefix_in_review_mode() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.approved_command_prefixes = vec!["echo".to_string()];

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["test"]}),
        )
        .await
        .unwrap();

    assert!(result.output.contains("test"));
}

#[tokio::test]
async fn test_guarded_process_exec_rejects_sandbox_off() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "inside").unwrap();
    let mut config = config::Config::default();
    config.security.sandbox_mode = config::SandboxMode::Off;
    config.security.approved_command_prefixes = vec!["cat".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "cat", "args": ["file.txt"]}),
        )
        .await;

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("sandbox_mode"));
}

/// The Linux refusal must name only levers that restore the sandbox: it is the
/// operator's whole guidance when no rung is available. It may not advertise
/// `security.sandbox_mode = 'off'`, a value the exec guard rejects, because
/// advising a bypass the platform refuses to honour sends the operator to a
/// second, unrelated error.
#[test]
fn linux_sandbox_refusal_names_only_levers_that_work() {
    let message = LINUX_SANDBOX_UNAVAILABLE;
    assert!(
        message.contains("bwrap"),
        "names the bwrap lever: {message}"
    );
    assert!(
        message.contains("Landlock"),
        "names the kernel lever: {message}"
    );
    assert!(
        message.contains("is rejected"),
        "states that disabling the sandbox is refused: {message}"
    );
    assert!(
        !message.contains("bypass"),
        "advertises no bypass: {message}"
    );
}

#[tokio::test]
async fn test_process_exec_full_access_runs_unlisted_host_command() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.approved_command_prefixes = vec!["uname".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    // `uname` is intentionally absent from the restricted operator
    // allowlist. Full access changes the execution boundary, not the
    // approval boundary, so this still requires the explicit prefix above.
    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "uname", "args": ["-s"]}))
        .await
        .unwrap();

    assert!(!result.output.trim().is_empty());
}

/// Full access is the rung with no sandbox behind the argv, so a credential
/// path carried inside a script body — invisible to every operand check — is
/// the shape that opened the operator's secret store. The command line itself
/// is the boundary; the same tool call with an ordinary argument still runs.
#[tokio::test]
async fn test_process_exec_denies_a_masked_path_hidden_in_a_script_body() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let mask = config::masked_state_dir_candidates()
        .into_iter()
        .find(|path| path.is_dir())
        .expect("the host exposes at least one operator-state dir");
    let script = format!(
        "import json;json.load(open('{}/secrets.json'))",
        mask.display()
    );

    let error = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": "python3", "args": ["-c", script]}),
        )
        .await
        .expect_err("a masked path inside a script body is denied");
    assert!(
        error.to_string().contains("masked"),
        "the denial names the masked boundary: {error}"
    );

    let allowed = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "echo", "args": ["ok"]}))
        .await
        .expect("an ordinary command is untouched");
    assert!(allowed.output.contains("ok"));
}

#[tokio::test]
async fn test_full_access_audit_warning_overrides_approved_prefix() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    config.security.approved_command_prefixes = vec!["rm".to_string()];
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "rm", "args": ["-rf", "target"]}),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("requires approval"));
    assert!(error.contains("Audit warning"));
}

/// Policy *execution* tests. Execution itself now runs on every platform
/// (Seatbelt on macOS, bubblewrap/Landlock on Linux, the policy-gated host
/// path on Windows); the sandbox-riding tests are split per platform — the
/// macOS set below, the Linux siblings next to the containment proof. The
/// policy *matcher* is covered on every platform by the reject tests below
/// (rejection happens before execution).
#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_policy_allows_non_allowlisted_command() {
    // A policy allowing `echo test` must bypass the hardcoded allowlist,
    // which does NOT include `cargo`. We use `echo` (which IS in the
    // allowlist) to confirm the policy path still executes correctly.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approved_command_prefixes = vec!["echo".to_string()];
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            ["test"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["test"]}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("test"),
        "policy-approved echo failed: {}",
        result.output
    );
}

#[tokio::test]
async fn test_process_exec_policy_read_only_still_sandboxes_operands() {
    let dir = tempdir().unwrap();
    let outside = dir
        .path()
        .parent()
        .unwrap()
        .join("oxmark-policy-outside.txt");
    std::fs::write(&outside, "outside").unwrap();
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "cat",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "cat",
                "args": [outside.to_string_lossy()]
            }),
        )
        .await;

    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("outside") || message.contains("workspace"),
        "expected workspace-scope rejection, got: {message}"
    );
    let _ = std::fs::remove_file(outside);
}

#[tokio::test]
async fn test_process_exec_runs_an_in_tree_parent_segment() {
    // The user-facing face of the location verdict. `cat docs/../marker.txt`
    // names a workspace file and runs; the spelling veto refused the call
    // before the child was spawned. A relative operand that leaves the
    // workspace still stops at validation, because the operand resolves
    // against the workspace before its parent segments are consumed.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("docs")).unwrap();
    std::fs::write(workspace.join("marker.txt"), "in tree\n").unwrap();
    let read_only_cat = || {
        let mut ctx = test_ctx_with_config(workspace.to_path_buf(), config::Config::default());
        ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
            shared::command_policy::CommandRule::new(
                "cat",
                Vec::<String>::new(),
                shared::command_policy::CommandWorkspaceAccess::ReadOnly,
                30,
            ),
        ]));
        ctx
    };

    let result = ProcessExecTool
        .execute(
            read_only_cat(),
            serde_json::json!({"command": "cat", "args": ["docs/../marker.txt"]}),
        )
        .await
        .expect("an in-tree parent segment must run");
    assert!(
        result.output.contains("in tree"),
        "output: {}",
        result.output
    );

    for escape in ["../../etc/passwd", "../escaped.txt"] {
        let error = ProcessExecTool
            .execute(
                read_only_cat(),
                serde_json::json!({"command": "cat", "args": [escape]}),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("resolves to"),
            "an escaping operand must be refused with its location: {escape} -> {error}"
        );
    }
}

#[test]
fn sandbox_denial_classifier_matches_each_rung_dialect() {
    // Each enforcement rung stamps its own dialect on a refused write
    // (see `is_sandbox_denial`). The classifier must recognize every one
    // and stay quiet for ordinary output.
    for denied in [
        "touch: w.txt: Read-only file system", // bwrap ro-bind (EROFS)
        "open: Operation not permitted",       // Seatbelt (EPERM)
        "OSError: [Errno 13] Permission denied: 'w.txt'", // Landlock (EACCES)
        "failed: EROFS",
        "io error: EACCES",
    ] {
        assert!(
            is_sandbox_denial(denied),
            "denial signature not classified: {denied}"
        );
    }
    for ordinary in [
        "",
        "hello world",
        "Exit code: 0",
        "warning: unused variable",
    ] {
        assert!(
            !is_sandbox_denial(ordinary),
            "ordinary output misclassified as a denial: {ordinary}"
        );
    }
}

/// Plan mode clamps a read-write policy rule to a read-only mount: the
/// same command that writes successfully outside plan mode is denied at
/// the filesystem boundary inside it, and the denial carries the
/// model-visible plan guidance line. macOS (Seatbelt) variant; the Linux
/// sibling (bwrap/Landlock) lives with the containment proof.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_plan_mode_clamps_read_write_rule_to_read_only() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.extra_child_path_dirs = sandbox_interpreter_path_dirs();
    if config.security.extra_child_path_dirs.is_empty() {
        eprintln!("skipping: no system python3 for the sandboxed child");
        return;
    }
    let write_file = r#"open("plan-write.txt", "w").write("x")"#;

    // Control leg (plan mode off): the read-write rule lets python3 write.
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config.clone());
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", write_file]}),
        )
        .await
        .unwrap();
    assert!(
        dir.path().join("plan-write.txt").exists(),
        "control leg: the read-write rule must permit the write when plan mode is off"
    );
    std::fs::remove_file(dir.path().join("plan-write.txt")).unwrap();

    // Plan-mode leg: the same rule, clamped to a read-only mount.
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.plan_mode = true;
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", write_file]}),
        )
        .await
        .unwrap();
    assert!(
        !dir.path().join("plan-write.txt").exists(),
        "plan mode must not permit the write"
    );
    assert!(
        result.error.is_some(),
        "the denied write must surface as a failed command"
    );
    assert!(
        result.output.contains("[plan mode]"),
        "the sandbox denial must carry the plan-mode guidance line: {}",
        result.output
    );
}

#[tokio::test]
async fn test_process_exec_plan_mode_skips_full_access_host_path() {
    // Plan mode outranks a full-access sandbox profile: process_exec must
    // fall through to the policy/allowlist resolution instead of running
    // directly on the host. With no task policy the static allowlist
    // applies — `python3` is not on it, so the observable is the
    // allowlist rejection rather than a host exec.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.plan_mode = true;
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["--version"]}),
        )
        .await;
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("safe allowlist"),
        "plan mode must resolve via the allowlist, not the full-access host path: {message}"
    );
}

#[tokio::test]
async fn test_process_exec_rejects_working_dir_outside_workspace() {
    // Containment: a cell must not be able to point process_exec
    // at a working directory outside the isolated cell workspace — the
    // directory is validated (canonicalized + containment-checked) before
    // any command runs, for both absolute and `..`-traversing requests.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config.clone());

    let outside = dir.path().parent().unwrap().to_path_buf();
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "echo", "args": ["x"],
                "working_dir": outside.to_string_lossy()
            }),
        )
        .await;
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("outside workspace"),
        "expected outside-workspace rejection, got: {message}"
    );

    // Relative traversal into the parent directory is rejected the same
    // way (canonicalize resolves `..` before the containment check).
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["x"], "working_dir": ".."}),
        )
        .await;
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("outside workspace"),
        "expected outside-workspace rejection, got: {message}"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_sandbox_denies_absolute_path_write_outside_workspace() {
    // The kernel-level containment proof for the mechanism. An
    // absolute path in an inline script passes argument validation (only
    // null bytes, newlines, and operands that resolve outside the roots are
    // blocked — direct exec, no shell), so the sandbox-exec profile rooted at
    // the cell workspace is the only layer that can stop the write. It must
    // deny it: the file outside the workspace never appears, even though the
    // command ran.
    //
    // The target has to sit outside *every* root the profile grants write
    // access to, and the Darwin user temp dir is one of them
    // (`DARWIN_USER_TEMP_DIR`) — which is exactly where `tempdir` puts its
    // cell, so a tempdir's own parent is a writable path. Writing there
    // asserted nothing; it only ever "passed" because `python3` could not
    // start at all (the developer-dir denial), which made the command fail
    // for an unrelated reason. `/private/tmp` is outside the workspace and
    // outside every granted root, so a denial there is the real claim.
    if resolve_command_path(&[], "python3").is_err() {
        eprintln!("skipping: python3 not resolvable on PATH");
        return;
    }
    let dir = tempdir().unwrap();
    let outside = std::path::Path::new("/private/tmp/oxagent-sandbox-escape.txt");
    let _ = std::fs::remove_file(outside);
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    let script = format!(
        "open({:?}, 'w').write('escaped')",
        outside.to_string_lossy()
    );
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", script]}),
        )
        .await;
    // The command must have RUN (the sandbox lets python3 start) and been
    // stopped at the write: python3 exits nonzero on the denied open(). A
    // nonzero exit proves the kernel denied the write instead of the
    // command never reaching it (e.g. a spawn error).
    let result = result.expect("the sandboxed command must start");
    assert!(
        result.error.is_some(),
        "python3 should have failed on the sandbox-denied write: {}",
        result.output
    );
    assert!(
        !outside.exists(),
        "sandboxed cell wrote outside its workspace: {}",
        result.output
    );
    let _ = std::fs::remove_file(outside);
}

/// Linux sandbox coverage: these siblings run only on Linux and skip when
/// neither rung is available on the machine (no bubblewrap binary on a
/// pre-5.13 kernel).
#[cfg(target_os = "linux")]
fn linux_sandbox_available() -> bool {
    super::bwrap_available() || super::landlock::landlock_available()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_process_exec_linux_sandbox_runs_policy_allowed_command() {
    if !linux_sandbox_available() {
        eprintln!("skipping: no Linux sandbox rung (bubblewrap/Landlock) on this machine");
        return;
    }
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            ["from-linux-sandbox"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["from-linux-sandbox"]}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("from-linux-sandbox"),
        "policy-approved echo must run through the Linux sandbox rung: {}",
        result.output
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_process_exec_linux_sandbox_denies_absolute_path_write_outside_workspace() {
    // The Linux twin of the Seatbelt containment proof: a policy-allowed
    // command starts inside the sandbox, but the write to an absolute path
    // outside the workspace is stopped by the rung — bwrap's read-only root
    // bind (EROFS) or the Landlock ruleset (EACCES). The file outside the
    // workspace never appears, even though the command ran.
    if !linux_sandbox_available() {
        eprintln!("skipping: no Linux sandbox rung (bubblewrap/Landlock) on this machine");
        return;
    }
    if resolve_command_path(&[], "python3").is_err() {
        eprintln!("skipping: python3 not resolvable on PATH");
        return;
    }
    // The escape target must sit on the read-only `/` mount: bwrap overlays a
    // writable tmpfs on `/tmp` (and the scratch dir is bound read-write), so
    // a tempdir-adjacent "outside" path would land on writable sand and the
    // write would succeed. `/etc` is the nearest always-hostile destination.
    let dir = tempdir().unwrap();
    let outside = PathBuf::from("/etc/oxmark-linux-sandbox-escape.txt");
    let _ = std::fs::remove_file(&outside);
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    let script = format!(
        "open({:?}, 'w').write('escaped')",
        outside.to_string_lossy()
    );
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", script]}),
        )
        .await
        .expect("the sandboxed command must start");
    assert!(
        result.error.is_some(),
        "python3 should have failed on the sandbox-denied write: {}",
        result.output
    );
    assert!(
        !outside.exists(),
        "sandboxed cell wrote outside its workspace: {}",
        result.output
    );
    let _ = std::fs::remove_file(outside);
}

/// The path-command rung is the one allowlist admission that can carry a
/// writable workspace, so it takes the same plan-mode clamp a read-write rule
/// takes — an unapproved plan must not reach a writable workspace through a
/// declared read root.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn test_process_exec_plan_mode_clamps_path_command_to_read_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let root = tempdir().unwrap();
    let script = root.path().join("writer");
    std::fs::write(&script, "#!/bin/sh\nprintf x > plan-path-write.txt\n").unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();

    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_read_roots = vec![root.path().to_string_lossy().into_owned()];
    let script_arg = script.to_string_lossy().into_owned();

    // Control leg (plan mode off): the declared read root admits the path
    // command and it may write its workspace.
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config.clone());
    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({ "command": script_arg }))
        .await
        .unwrap();
    assert!(
        dir.path().join("plan-path-write.txt").exists(),
        "control leg: an admitted path command must be able to write when plan mode is off: {}",
        result.output
    );
    std::fs::remove_file(dir.path().join("plan-path-write.txt")).unwrap();

    // Plan-mode leg: same admission, read-only mount.
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.plan_mode = true;
    ProcessExecTool
        .execute(ctx, serde_json::json!({ "command": script_arg }))
        .await
        .unwrap();
    assert!(
        !dir.path().join("plan-path-write.txt").exists(),
        "plan mode must not permit an admitted path command to write the workspace"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_process_exec_linux_plan_mode_clamps_read_write_rule_to_read_only() {
    // Plan mode's read-only clamp rides the same sandbox rungs on Linux:
    // the write that succeeds with plan mode off is denied (EROFS under
    // bwrap, EACCES under Landlock) and the denial carries the model-visible
    // plan guidance line.
    if !linux_sandbox_available() {
        eprintln!("skipping: no Linux sandbox rung (bubblewrap/Landlock) on this machine");
        return;
    }
    if resolve_command_path(&[], "python3").is_err() {
        eprintln!("skipping: python3 not resolvable on PATH");
        return;
    }
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let write_file = r#"open("plan-write.txt", "w").write("x")"#;

    // Control leg (plan mode off): the read-write rule lets python3 write.
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config.clone());
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", write_file]}),
        )
        .await
        .unwrap();
    assert!(
        dir.path().join("plan-write.txt").exists(),
        "control leg: the read-write rule must permit the write when plan mode is off"
    );
    std::fs::remove_file(dir.path().join("plan-write.txt")).unwrap();

    // Plan-mode leg: the same rule, clamped to a read-only mount.
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.plan_mode = true;
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "python3", "args": ["-c", write_file]}),
        )
        .await
        .unwrap();
    assert!(
        !dir.path().join("plan-write.txt").exists(),
        "plan mode must not permit the write"
    );
    assert!(
        result.error.is_some(),
        "the denied write must surface as a failed command"
    );
    assert!(
        result.output.contains("[plan mode]"),
        "the sandbox denial must carry the plan-mode guidance line: {}",
        result.output
    );
}

#[tokio::test]
async fn test_process_exec_policy_rejects_unmatched_command() {
    // Under a human-in-the-loop approval policy, an
    // unmatched command must not die at the policy wall — it falls through
    // to the approval gate so the operator can decide (with no broker wired,
    // the gate's "requires approval" error proves it got there).
    let dir = tempdir().unwrap();
    let mut ctx = test_ctx(dir.path().to_path_buf());
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "cargo",
            ["check"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));
    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "rm"}))
        .await;
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("requires approval"),
        "unmatched command must reach the approval gate under prompt: {}",
        msg
    );
    assert!(
        msg.contains("Audit warning: command is outside the command policy"),
        "unmatched commands must require a fresh approval: {}",
        msg
    );
}

#[tokio::test]
async fn test_process_exec_policy_rejects_wrong_args_prefix() {
    let dir = tempdir().unwrap();
    let mut ctx = test_ctx(dir.path().to_path_buf());
    // Unattended: nobody is watching, so the policy stays the sole gate and
    // a command outside every rule (cargo test is NOT allowed — the rule
    // only permits cargo check) keeps its hard, non-retryable denial.
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "cargo",
            ["check"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "cargo", "args": ["test"]}),
        )
        .await;
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("command policy"));
}

// ── Process Exec Security Tests ──

#[test]
fn test_validate_command_rejects_paths() {
    // A path is a file, not the authorization identity a policy rule matches,
    // so the allowlist path sends it to `validate_command_with_roots` and this
    // one refuses the spelling with the levers named.
    for command in ["/usr/bin/rm", "../hidden", "scripts/check-worktree.sh"] {
        let error = validate_command(command).unwrap_err().to_string();
        assert!(
            error.contains("must be a plain command name"),
            "{command}: {error}"
        );
    }
    // A dot is a name, not a path: versioned interpreters (`python3.12`) are
    // names the policy path resolves, and only the allowlist decides here.
    assert!(validate_command("malware.exe").is_err());
}

#[test]
fn test_validate_command_rejects_unknown() {
    // Not in the allowlist.
    assert!(validate_command("rm").is_err());
    // "curl|bash" is shell syntax, not a pipeline: the tool never interprets
    // a command line, so the metacharacter guard names the real constraint.
    let error = validate_command("curl|bash").unwrap_err().to_string();
    assert!(error.contains("shell syntax"), "{error}");
}

#[test]
fn test_validate_command_allows_known() {
    assert!(validate_command("git").is_ok());
    assert!(validate_command("cat").is_ok());
}

#[test]
fn test_validate_args_blocks_shell_injection() {
    let dir = validation_workspace();
    let workspace = dir.path();
    let ok = validate_command("echo").unwrap();
    // Only patterns dangerous in direct exec remain blocked: null bytes and
    // newlines, plus a path operand that resolves outside the roots. Shell
    // metacharacters (`;`, `>`, `|`, etc.) are NOT blocked — `process_exec`
    // uses direct exec (Command::new(path).args(argv)), not a shell, so
    // they're inert literal characters in the child's argv.
    for bad in ["../../../etc/passwd", "file.txt\0.sh", "hello\nrm -rf /"] {
        assert!(
            validate_args("echo", &[bad.to_string()], workspace, ok).is_err(),
            "should reject {bad:?}"
        );
    }
    // Shell metacharacters that are now allowed (direct exec = literal):
    for safe in [
        "import sys; sys.path.insert(0, 'src')",
        "> /dev/null",
        "a | b",
    ] {
        assert!(
            validate_args("echo", &[safe.to_string()], workspace, ok).is_ok(),
            "should allow shell metacharacter in direct-exec arg: {safe:?}"
        );
    }
}

#[test]
fn test_validate_args_allows_multiline_payload_args() {
    // The corpus's largest exec-failure class: multi-line `-c` scripts and
    // `git commit -m` messages (165+ rejections in five days) are payload
    // values the child parses as content — a newline there is intended, and
    // direct exec never interprets them through a shell.
    let dir = validation_workspace();
    let workspace = dir.path();
    let multiline = "echo one\necho two\n".to_string();

    // The shell payload is the argument after `-c`, for bash and sh.
    assert!(newline_exempt_payload(
        "bash",
        &["-c".to_string(), multiline.clone()],
        1
    ));
    assert!(newline_exempt_payload(
        "sh",
        &["-c".to_string(), multiline.clone()],
        1
    ));
    // The `-c` flag itself is not a payload.
    assert!(!newline_exempt_payload(
        "bash",
        &["-c".to_string(), multiline.clone()],
        0
    ));
    assert!(!newline_exempt_payload(
        "bash",
        &["-x".to_string(), multiline.clone()],
        1
    ));

    let git = CommandAccess::WorkspaceReadWrite;
    assert!(validate_args(
        "git",
        &[
            "commit".to_string(),
            "-m".to_string(),
            "subject line\n\nbody paragraph\n".to_string()
        ],
        workspace,
        git
    )
    .is_ok());
    assert!(validate_args(
        "git",
        &[
            "commit".to_string(),
            "--message=subject\n\nbody".to_string()
        ],
        workspace,
        git
    )
    .is_ok());

    // The guard keeps its teeth: null bytes stay blocked on exempt payloads,
    // `git -c` values (parsed one key per line — the named injection
    // scenario) stay blocked, and non-payload arguments keep the pattern set.
    let failing: Vec<(&str, Vec<String>)> = vec![
        (
            "git",
            vec![
                "commit".to_string(),
                "-m".to_string(),
                "msg\n\0".to_string(),
            ],
        ),
        (
            "git",
            vec![
                "-c".to_string(),
                "core.hooksPath=/x\nuser.name=evil".to_string(),
                "status".to_string(),
            ],
        ),
        ("echo", vec!["hello\nrm -rf /".to_string()]),
    ];
    for (command, args) in failing {
        // `git commit` runs at the writable rung (a read-only policy rejects
        // the subcommand before the arg guard is reached).
        let access = if command == "git" {
            CommandAccess::WorkspaceReadWrite
        } else {
            validate_command(command).unwrap()
        };
        assert!(
            validate_args(command, &args, workspace, access).is_err(),
            "should still reject {command} {args:?}"
        );
    }
}

#[test]
fn test_validate_args_allows_clustered_shell_and_interpreter_scripts() {
    // The corpus's dominant refusal shapes: the inline program the guard
    // already exempts for `bash -c`, spelled as a clustered flag (`-lc`,
    // `-ec`) or handed to an interpreter's program flag. Every one of these
    // leaves the child parsing the value as a program, and direct exec never
    // interprets it through a shell — the `-c`-only check refused 175 of the
    // 243 newline rejections in the transcript for the spelling alone.
    let dir = validation_workspace();
    let workspace = dir.path();
    let multiline = "cd /tmp\necho one\n".to_string();
    for (command, flag) in [
        ("bash", "-lc"),
        ("bash", "-ec"),
        ("bash", "-x -c"),
        ("sh", "-lc"),
        ("zsh", "-ic"),
        ("python3", "-c"),
        ("python3.12", "-c"),
        ("node", "-e"),
        ("node", "--eval"),
        ("perl", "-e"),
    ] {
        let mut args: Vec<String> = flag.split(' ').map(str::to_string).collect();
        args.push(multiline.clone());
        assert!(
            validate_args(command, &args, workspace, CommandAccess::WorkspaceReadWrite).is_ok(),
            "should allow a multi-line {command} {flag} program"
        );
    }

    // Only the program slot is exempt: a trailing operand keeps the block,
    // and a shell flag cluster without `c` never introduces a program.
    for args in [
        vec![
            "-c".to_string(),
            "echo one\n".to_string(),
            "arg\ntwo".to_string(),
        ],
        vec!["-x".to_string(), "echo one\n".to_string()],
    ] {
        assert!(
            validate_args("bash", &args, workspace, CommandAccess::WorkspaceReadWrite).is_err(),
            "should still reject bash {args:?}"
        );
    }

    // A program flag after the script file is that file's own argument, not a
    // program slot: the payload rule reads leading flags only.
    let script_argv = vec![
        "probe.py".to_string(),
        "-c".to_string(),
        "print('a')\nprint('b')".to_string(),
    ];
    assert!(validate_args(
        "python3",
        &script_argv,
        workspace,
        CommandAccess::WorkspaceReadWrite
    )
    .is_err());
}

#[test]
fn test_validate_args_judges_traversal_by_location() {
    // The verdict is where an operand lands, not how it is spelled.
    // `docs/../Cargo.toml` is the workspace's own manifest, and the same
    // `../` from a subdirectory still points inside the tree; only a path
    // that leaves the roots is refused, and the refusal names the location it
    // resolved to.
    let dir = validation_workspace();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("docs")).unwrap();
    std::fs::write(workspace.join("Cargo.toml"), "[package]\n").unwrap();

    for access in [
        CommandAccess::WorkspaceReadWrite,
        CommandAccess::WorkspaceReadOnly,
    ] {
        for arg in ["docs/../Cargo.toml", "./docs/../Cargo.toml"] {
            assert!(
                validate_args("cat", &[arg.to_string()], workspace, access).is_ok(),
                "an in-tree parent segment names a workspace path: {arg} ({access:?})"
            );
        }
    }

    // A subdirectory's `..` reaches the workspace root itself.
    assert!(super::process::validate_args_in_dir(
        "bash",
        &["../verify.sh".to_string()],
        workspace,
        &[],
        &[],
        &workspace.join("docs"),
        CommandAccess::WorkspaceReadWrite,
    )
    .is_ok());

    // Escaping the roots is still refused, and the message carries the
    // resolved target instead of only the spelling.
    let error = validate_args(
        "cat",
        &["../../etc/passwd".to_string()],
        workspace,
        CommandAccess::WorkspaceReadWrite,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("resolves to"), "{error}");
    assert!(error.contains("outside the workspace"), "{error}");
    assert!(error.contains("sandbox_read_roots"), "{error}");

    // A script body is the program's own grammar, not a path operand: it
    // names no location this layer can judge, and the sandbox profile bounds
    // what it opens. Refusing the spelling here blocked the legal shape — a
    // probe that reads a sibling checkout by construction — while the escape
    // it was meant to stop stayed reachable through any absolute path.
    for (command, flag) in [("bash", "-lc"), ("python3", "-c")] {
        let args = vec![
            flag.to_string(),
            "open('../../../etc/passwd')\n".to_string(),
        ];
        assert!(
            validate_args(command, &args, workspace, CommandAccess::WorkspaceReadWrite).is_ok(),
            "{command} {flag} bodies are not path operands"
        );
    }

    // A search pattern that happens to carry the two characters is a regex,
    // not a path.
    assert!(validate_args(
        "grep",
        &["\\.\\./|traversal".to_string()],
        workspace,
        CommandAccess::WorkspaceReadOnly
    )
    .is_ok());
}

#[test]
fn test_git_subcommand_flags_are_not_global_flags() {
    // `-c` is git's per-invocation config override only in the global-flag
    // region, before the subcommand word. `git switch -c <branch>` and
    // `git grep -c` spell their own flag the same way, and the position-blind
    // scan refused them with copy about config overrides that did not apply.
    let dir = validation_workspace();
    let workspace = dir.path();
    let write = CommandAccess::WorkspaceReadWrite;
    for args in [
        vec!["switch".to_string(), "-c".to_string(), "probe".to_string()],
        vec![
            "grep".to_string(),
            "-c".to_string(),
            "CommandPolicy".to_string(),
        ],
        vec![
            "checkout".to_string(),
            "-b".to_string(),
            "probe".to_string(),
        ],
    ] {
        assert!(
            validate_args("git", &args, workspace, write).is_ok(),
            "should allow git {args:?}"
        );
    }
    for args in [
        vec![
            "-c".to_string(),
            "core.pager=cat".to_string(),
            "status".to_string(),
        ],
        vec![
            "-C".to_string(),
            "/elsewhere".to_string(),
            "status".to_string(),
        ],
    ] {
        assert!(
            validate_args("git", &args, workspace, write).is_err(),
            "should still refuse git {args:?}"
        );
    }
}

#[test]
fn test_arguments_too_long_names_the_script_file_escape() {
    // A payload over the argv budget has the same escape as a newline: write
    // the script to a file and exec the file. The bare limit left models
    // trimming a probe by hand.
    let dir = validation_workspace();
    let workspace = dir.path();
    let args = vec!["-c".to_string(), "x".repeat(10_100)];
    let message = validate_args(
        "python3",
        &args,
        workspace,
        CommandAccess::WorkspaceReadWrite,
    )
    .unwrap_err()
    .to_string();
    assert!(message.contains("Arguments too long"), "{message}");
    assert!(message.contains("docs/scratch/harnesses/"), "{message}");
    assert!(message.contains("`process_exec`"), "{message}");
    println!("ARGS-TOO-LONG REJECTION: {message}");
}

#[test]
fn test_validate_args_allows_safe_args() {
    let dir = validation_workspace();
    let workspace = dir.path();
    // Two representatives: a read-only flag command and a subcommand.
    assert!(validate_args(
        "ls",
        &["-la".to_string(), ".".to_string()],
        workspace,
        validate_command("ls").unwrap()
    )
    .is_ok());
    assert!(validate_args(
        "git",
        &["status".to_string()],
        workspace,
        validate_command("git").unwrap()
    )
    .is_ok());
}

#[test]
fn test_validate_args_restricted_flags() {
    let dir = validation_workspace();
    let workspace = dir.path();
    assert!(validate_args(
        "git",
        &["push".to_string()],
        workspace,
        validate_command("git").unwrap()
    )
    .is_err());
    assert!(validate_args(
        "git",
        &["-c".to_string(), "status".to_string()],
        workspace,
        validate_command("git").unwrap()
    )
    .is_err());
    // The git denials name the sanctioned shape, not a bare wall:
    // `working_dir` for repository-location flags, no-path for config.
    let err = validate_args(
        "git",
        &[
            "-C".to_string(),
            "/elsewhere".to_string(),
            "status".to_string(),
        ],
        workspace,
        validate_command("git").unwrap(),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Flag '-C' is not allowed for 'git'"),
        "msg: {msg}"
    );
    assert!(msg.contains("`working_dir`"), "msg: {msg}");
    // Live read-back of the exact model-visible rejection (--nocapture).
    println!("GIT FLAG DENIAL (-C): {msg}");

    let err = validate_args(
        "git",
        &["-c".to_string(), "status".to_string()],
        workspace,
        validate_command("git").unwrap(),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Flag '-c' is not allowed for 'git'"),
        "msg: {msg}"
    );
    assert!(msg.contains("Per-invocation git config"), "msg: {msg}");
    println!("GIT FLAG DENIAL (-c): {msg}");
    assert!(validate_args(
        "grep",
        &[
            "-f".to_string(),
            "patterns.txt".to_string(),
            "file.txt".to_string()
        ],
        workspace,
        validate_command("grep").unwrap()
    )
    .is_err());
    assert!(validate_args(
        "jq",
        &[
            "-f".to_string(),
            "program.jq".to_string(),
            "file.txt".to_string()
        ],
        workspace,
        validate_command("jq").unwrap()
    )
    .is_err());
    assert!(validate_args(
        "find",
        &["-exec".to_string(), "rm".to_string()],
        workspace,
        validate_command("find").unwrap()
    )
    .is_err());
}

#[test]
fn test_validate_args_limits() {
    let dir = validation_workspace();
    let workspace = dir.path();
    // Too many args
    let many_args: Vec<String> = (0..60).map(|i| format!("arg{}", i)).collect();
    assert!(validate_args("ls", &many_args, workspace, validate_command("ls").unwrap()).is_err());
    // Args too long
    let long_args: Vec<String> = vec!["x".repeat(11_000)];
    assert!(validate_args(
        "cat",
        &long_args,
        workspace,
        validate_command("cat").unwrap()
    )
    .is_err());
}

#[test]
fn test_validate_args_blocks_host_path_reads() {
    let dir = validation_workspace();
    let workspace = dir.path();
    assert!(validate_args(
        "cat",
        &["/etc/passwd".to_string()],
        workspace,
        validate_command("cat").unwrap()
    )
    .is_err());
    assert!(validate_args(
        "ls",
        &["../outside".to_string()],
        workspace,
        validate_command("ls").unwrap()
    )
    .is_err());
}

#[test]
fn test_private_host_guards() {
    assert!(is_blocked_host_name("localhost"));
    assert!(is_blocked_host_name("host.docker.internal"));
    assert!(is_blocked_ip(IpAddr::V4(std::net::Ipv4Addr::new(
        127, 0, 0, 1
    ))));
    assert!(is_blocked_ip(IpAddr::V4(std::net::Ipv4Addr::new(
        192, 168, 1, 10
    ))));
    assert!(is_blocked_ip(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)));
    assert!(!is_blocked_host_name("example.com"));
}

// ── HTML to clean text ──

#[test]
fn test_html_to_clean_text() {
    let html = r#"<html><body><main><h1>Title</h1><p>Some paragraph text here that should be included.</p></main></body></html>"#;
    let text = html_to_clean_text(html);
    assert!(text.contains("Title"));
    assert!(text.contains("paragraph text"));
}

// ── ApprovalPolicy: shell gate ──

#[tokio::test]
async fn test_shell_runs_auto_under_unattended() {
    // Under Unattended, shell commands run without an approval stop even
    // when not on the prefix allowlist.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    // No approved_command_prefixes entry for echo, yet it must still run.
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["free"]}),
        )
        .await
        .unwrap();
    assert!(result.output.contains("free"));
}

// ── ApprovalPolicy: file-write gate ──

#[tokio::test]
async fn test_patch_requires_approval_under_prompt() {
    // Under Prompt, a write with no broker wired must error with the
    // approval-required message (rather than silently applying).
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("f.txt"), "old\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "f.txt", "old_text": "old", "new_text": "new"}
            ]}),
        )
        .await;
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("requires approval") && msg.contains("file write"),
        "expected approval-required error, got: {msg}"
    );
    // File must be unchanged.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
        "old\n"
    );
}

#[tokio::test]
async fn test_patch_applies_auto_under_workspace() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("f.txt"), "old\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "f.txt", "old_text": "old", "new_text": "new"}
            ]}),
        )
        .await
        .unwrap();
    assert!(result.data.unwrap()["applied"].as_bool().unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
        "new\n"
    );
}

#[tokio::test]
async fn patch_update_not_found_includes_file_hint() {
    // When old_text isn't present, the error must carry a corrective signal
    // (the file's first line + a re-read hint) so a model that's about to
    // retry verbatim has something to adjust toward — not just the path.
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("edit.txt"),
        "actual content here\nsecond line\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "edit.txt", "old_text": "nonexistent", "new_text": "x"}
            ]}),
        )
        .await
        .expect_err("missing old_text must error");
    let msg = err.to_string();
    assert!(msg.contains("was not found in 'edit.txt'"), "msg: {msg}");
    // The corrective signal: the first line and the byte count.
    assert!(msg.contains("actual content here"), "msg: {msg}");
    assert!(msg.contains("bytes"), "msg: {msg}");
    assert!(msg.contains("Re-read"), "msg: {msg}");
}

#[tokio::test]
async fn patch_update_not_found_names_near_match_line() {
    // A drifted old_text still names the file line it was aimed at: the
    // rejection points at the closest content line, not the head.
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("ledger.md"),
        "# Ledger\n\n## Run 7\n\n- retries = 3\n- attempts = 9\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "ledger.md", "old_text": "- retries = 5", "new_text": "- retries = 7"}
            ]}),
        )
        .await
        .expect_err("missing old_text must error");
    let msg = err.to_string();
    assert!(msg.contains("Closest match: file line 5"), "msg: {msg}");
    assert!(msg.contains("- retries = 3"), "msg: {msg}");
    assert!(msg.contains("old_text line 1"), "msg: {msg}");
    assert!(
        !msg.contains("The file currently starts with"),
        "msg: {msg}"
    );
    // The tail anchor names the file's actual current last line.
    assert!(msg.contains("To append at the end"), "msg: {msg}");
    assert!(msg.contains("line 6"), "msg: {msg}");
    assert!(msg.contains("- attempts = 9"), "msg: {msg}");
    // Live read-back of the exact model-visible rejection (--nocapture).
    println!("EDIT NOT-FOUND REJECTION (near match): {msg}");
}

#[tokio::test]
async fn patch_update_not_found_names_surviving_old_line() {
    // Multi-line old_text where one line survives verbatim: the anchor is
    // that exact line at its file position.
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("doc.md"),
        "intro\nstable anchor marker line\noutro\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "doc.md",
                 "old_text": "stale first line changed\nstale second line changed\nstable anchor marker line",
                 "new_text": "rebuilt"}
            ]}),
        )
        .await
        .expect_err("missing old_text must error");
    let msg = err.to_string();
    assert!(msg.contains("Anchor: old_text line 3"), "msg: {msg}");
    assert!(msg.contains("still exists at file line 2"), "msg: {msg}");
    assert!(msg.contains("stable anchor marker line"), "msg: {msg}");
    assert!(msg.contains("Re-read the file with `read`"), "msg: {msg}");
    assert!(msg.contains("To append at the end"), "msg: {msg}");
}

#[tokio::test]
async fn patch_update_not_found_falls_back_to_head_with_append_idiom() {
    // Nothing in old_text resembles the file: the head stays the fallback,
    // and the tail-anchor append idiom names the actual last line.
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "# Notes\n- item one\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "notes.md",
                 "old_text": "completely unrelated prose block", "new_text": "x"}
            ]}),
        )
        .await
        .expect_err("missing old_text must error");
    let msg = err.to_string();
    assert!(
        msg.contains("The file currently starts with: \"# Notes\""),
        "msg: {msg}"
    );
    assert!(msg.contains("Re-read the file with `read`"), "msg: {msg}");
    assert!(msg.contains("To append at the end"), "msg: {msg}");
    assert!(msg.contains("line 2: \"- item one\""), "msg: {msg}");
}

#[tokio::test]
async fn patch_update_not_found_preview_is_char_boundary_safe() {
    // The preview cuts at 120 bytes; a multibyte character astride the cut
    // must truncate cleanly instead of panicking the error path.
    let dir = tempdir().unwrap();
    let wide = format!("x{}", "é".repeat(100)); // 201 bytes; byte 120 is mid-char
    std::fs::write(dir.path().join("wide.md"), format!("{wide}\nsecond\n")).unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "wide.md",
                 "old_text": "zzzz nothing matches this line", "new_text": "x"}
            ]}),
        )
        .await
        .expect_err("missing old_text must error");
    let msg = err.to_string();
    assert!(msg.contains("The file currently starts with"), "msg: {msg}");
    assert!(msg.contains("…"), "msg: {msg}");
    assert!(msg.contains("bytes"), "msg: {msg}");
}

#[tokio::test]
async fn patch_update_multi_match_line_numbers_are_one_based() {
    // Column-0 matches must report 1-based file lines. A prefix ending in a
    // newline carries one fewer `lines()` entry than its newline count, so
    // counting lines of `content[..offset]` under-reports by one exactly
    // when the match starts at a line boundary — the common case for
    // whole-line old_text.
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("dup.txt"), "beta\nbeta\ngamma\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let err = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [
                {"op": "update", "path": "dup.txt", "old_text": "beta", "new_text": "BETA"}
            ]}),
        )
        .await
        .expect_err("multi-match without replace_all must error");
    let msg = err.to_string();
    assert!(msg.contains("found 2 matches"), "msg: {msg}");
    // "beta" sits on lines 1 and 2 — reported as themselves, not 0 and 1.
    assert!(msg.contains("line(s) 1, 2"), "msg: {msg}");
    assert!(!msg.contains("line(s) 0"), "msg: {msg}");
}

#[tokio::test]
async fn test_patch_dry_run_skips_approval_gate() {
    // Dry runs never hit the approval gate (nothing is written).
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("f.txt"), "old\n").unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({
                "dry_run": true,
                "operations": [
                    {"op": "update", "path": "f.txt", "old_text": "old", "new_text": "new"}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(
        !result.data.unwrap()["applied"].as_bool().unwrap(),
        "dry_run must report applied=false"
    );
    // And the file is untouched.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
        "old\n"
    );
}

// ── timed child runs ──
// The `KillOnDropChild` suite is superseded by the deadline-kill tests
// (`timed_command_*`): the runner now kills and reaps the child's process
// group at the deadline inline, which subsumes drop-kill semantics.

/// The F-02 regression: `format_command_output` truncated with
/// `String::truncate` at the raw byte cap, which panics when the cap
/// lands mid-char. A successful multibyte-heavy command (CJK/emoji output
/// crossing 500 KB) surfaced as a task-join error and the model retried
/// blindly. The cut must land on a char boundary ≤ the cap.
#[test]
fn format_command_output_truncates_on_a_char_boundary() {
    // 200_000 × 3-byte CJK chars = 600_000 bytes; the 500_000-byte cap
    // falls mid-char (500_000 = 3·166_666 + 2).
    let chunk = "界".repeat(200_000);
    let output = std::process::Output {
        status: std::process::ExitStatus::default(), // success
        stdout: chunk.into_bytes(),
        stderr: Vec::new(),
    };
    // Pre-fix this panicked inside the truncate; post-fix it must return.
    let (success, result) =
        format_command_output(output, "test").expect("no panic on multibyte cut");
    assert!(success);
    assert!(result.ends_with("... (output truncated)"));
    // Retained body = floor_char_boundary(500_000) = 499_998 bytes.
    let body_len = result.len() - "\n... (output truncated)".len();
    assert_eq!(
        body_len, 499_998,
        "cut must land on the last boundary ≤ cap"
    );
    assert!(
        result.is_char_boundary(body_len),
        "the cut must not split a character"
    );
}

/// The cap is a *byte* cap; an ASCII-heavy body cuts at exactly the cap.
#[test]
fn format_command_output_truncates_ascii_at_exact_cap() {
    let output = std::process::Output {
        status: std::process::ExitStatus::default(),
        stdout: vec![b'a'; 600_000],
        stderr: Vec::new(),
    };
    let (success, result) = format_command_output(output, "test").expect("truncation succeeds");
    assert!(success);
    assert!(result.ends_with("... (output truncated)"));
    let body_len = result.len() - "\n... (output truncated)".len();
    assert_eq!(body_len, 500_000, "ASCII cut stays at the exact cap");
}

/// `effective_approval_policy` is the dogfooding dial: a per-session
/// override (set from `oxmark.approval_policy` metadata) wins over the
/// configured `config.security.approval_policy`. `None` falls back to the
/// configured value. This pins both directions so a
/// future refactor can't silently regress the override.
#[test]
fn effective_approval_policy_override_wins_over_config() {
    let mut ctx = test_ctx(std::path::PathBuf::from("/tmp"));
    // Default config policy is Prompt.
    assert_eq!(
        effective_approval_policy(&ctx),
        config::ApprovalPolicy::Prompt
    );
    // Override wins.
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    assert_eq!(
        effective_approval_policy(&ctx),
        config::ApprovalPolicy::Unattended
    );
    // Clearing the override falls back to config.
    ctx.approval_policy_override = None;
    assert_eq!(
        effective_approval_policy(&ctx),
        config::ApprovalPolicy::Prompt
    );
    // A non-default config + a different override: override still wins.
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Prompt);
    assert_eq!(
        effective_approval_policy(&ctx),
        config::ApprovalPolicy::Prompt,
        "override (Prompt) must win over configured Workspace"
    );
}

/// `effective_sandbox_mode` mirrors `effective_approval_policy`: a per-session
/// override (set from `oxmark.sandbox_mode` metadata) wins over the configured
/// `config.security.sandbox_mode`; `None` falls back to config. Pins both
/// directions so a refactor can't silently regress the override.
#[test]
fn effective_sandbox_mode_override_wins_over_config() {
    let mut ctx = test_ctx(std::path::PathBuf::from("/tmp"));
    // Default config mode is NonMain.
    assert_eq!(effective_sandbox_mode(&ctx), config::SandboxMode::NonMain);
    // Override wins.
    ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
    assert_eq!(
        effective_sandbox_mode(&ctx),
        config::SandboxMode::FullAccess
    );
    // Clearing the override falls back to config.
    ctx.sandbox_mode_override = None;
    assert_eq!(effective_sandbox_mode(&ctx), config::SandboxMode::NonMain);
    // A non-default config + a different override: override still wins.
    let mut config = config::Config::default();
    config.security.sandbox_mode = config::SandboxMode::Off;
    ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
    ctx.sandbox_mode_override = Some(config::SandboxMode::All);
    assert_eq!(
        effective_sandbox_mode(&ctx),
        config::SandboxMode::All,
        "override (All) must win over configured Off"
    );
}

#[tokio::test]
async fn search_and_list_skip_build_artifact_directories() {
    // An unpruned grep walked 610k files under target/
    // and node_modules/ on an external SSD and took ~50s per call. The grep
    // tool description already promised these directories were skipped.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("target/debug/deps")).unwrap();
    std::fs::create_dir_all(workspace.join("node_modules/pkg")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "needle in source\n").unwrap();
    std::fs::write(
        workspace.join("target/debug/deps/artifact.rs"),
        "needle in target\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("node_modules/pkg/index.js"),
        "needle in deps\n",
    )
    .unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(ctx.clone(), serde_json::json!({"query": "needle"}))
        .await
        .unwrap();
    assert!(
        grep.output.contains("src/lib.rs"),
        "source hit kept: {}",
        grep.output
    );
    assert!(
        !grep.output.contains("target/") && !grep.output.contains("node_modules/"),
        "artifact hits pruned: {}",
        grep.output
    );

    let glob = GlobTool
        .execute(
            ctx,
            serde_json::json!({"pattern": "**/*", "max_depth": 6, "max_results": 500}),
        )
        .await
        .unwrap();
    assert!(
        glob.output.contains("src/lib.rs"),
        "source file listed: {}",
        glob.output
    );
    assert!(
        !glob.output.contains("target/") && !glob.output.contains("node_modules/"),
        "artifact dirs not listed: {}",
        glob.output
    );
}

#[tokio::test]
async fn explicit_path_inside_build_artifact_dir_is_searched() {
    // Pruning applies to directories met during descent, never to the
    // caller's explicit starting path — the escape hatch for legitimately
    // needing evidence out of target/ or node_modules/.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::create_dir_all(workspace.join("target/doc")).unwrap();
    std::fs::write(workspace.join("target/doc/assets.md"), "needle in docs\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(
            ctx,
            serde_json::json!({"query": "needle", "path": "target/doc"}),
        )
        .await
        .unwrap();
    assert!(
        grep.output.contains("target/doc/assets.md"),
        "explicit start path is honored: {}",
        grep.output
    );
}

#[tokio::test]
async fn search_respects_gitignore_in_git_repos() {
    // ripgrep parity: the repo's own ignore declaration is the scope
    // contract — a gitignored directory is skipped in a git repo even when
    // its name is not on the hardcoded artifact floor.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join(".gitignore"), "generated-code/\n").unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(workspace)
        .output()
        .expect("git init in tempdir");
    assert!(git.status.success(), "git init failed: {:?}", git);
    std::fs::create_dir_all(workspace.join("generated-code")).unwrap();
    std::fs::write(workspace.join("generated-code/skip.rs"), "needle ignored\n").unwrap();
    std::fs::write(workspace.join("kept.rs"), "needle kept\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    let grep = GrepTool
        .execute(ctx, serde_json::json!({"query": "needle"}))
        .await
        .unwrap();
    assert!(grep.output.contains("kept.rs"), "kept hit: {}", grep.output);
    assert!(
        !grep.output.contains("generated-code/"),
        "gitignored dir pruned: {}",
        grep.output
    );
}

#[tokio::test]
async fn sandbox_read_path_miss_names_nearby_files_for_a_corrected_retry() {
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    let uploads = workspace.join(".oxagent/uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    std::fs::write(uploads.join("aaaa-image.jpeg"), "x").unwrap();
    std::fs::write(uploads.join("bbbb-image.jpeg"), "x").unwrap();
    // Dot-prefixed staging files stay out of the hint — they are engine
    // internals, never what the model meant to read.
    std::fs::write(uploads.join(".hidden-tmp"), "x").unwrap();

    let error = sandbox_read_path(
        workspace,
        Path::new(".oxagent/uploads/mangled-image.jpeg"),
        true,
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("Path '.oxagent/uploads/mangled-image.jpeg' does not exist in workspace."),
        "the uniform miss dialect must stay the message prefix, got: {message}"
    );
    assert!(
        message.contains("'aaaa-image.jpeg'") && message.contains("'bbbb-image.jpeg'"),
        "siblings must be named for a corrected retry, got: {message}"
    );
    assert!(!message.contains("hidden-tmp"), "dotfiles must not surface");

    // A miss whose parent does not exist stays a bare dialect line — there is
    // nothing to suggest.
    let bare = sandbox_read_path(workspace, Path::new("no/such/dir/file.txt"), true)
        .unwrap_err()
        .to_string();
    assert_eq!(
        bare, "Tool error: Path 'no/such/dir/file.txt' does not exist in workspace",
        "no parent, no hint"
    );
}

#[tokio::test]
async fn grep_by_default_searches_every_text_file_not_just_code_extensions() {
    // A hidden default allowlist of code-ish extensions once made plain
    // grep silently skip .log/.conf/.csv and extensionless files — the model
    // got "(no matches)" for text that existed and had no way to tell a
    // filter from an absence (an oxharness smoke cell burned a whole run
    // grep-ing a .log corpus that held the answer). Default must be: every
    // non-ignored text file; `extensions` is the explicit narrowing lever.
    let dir = tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("shard_00.log"), "a code=ERR-4821 b\n").unwrap();
    std::fs::write(workspace.join("deploy.conf"), "timeout_ms = 2500\n").unwrap();
    std::fs::write(workspace.join("Makefile"), "BEACON CODE: HX-1\n").unwrap();
    let ctx = test_ctx(workspace.to_path_buf());

    for (query, expected_path) in [
        ("code=ERR", "shard_00.log"),
        ("2500", "deploy.conf"),
        ("BEACON", "Makefile"),
    ] {
        let grep = GrepTool
            .execute(
                ctx.clone(),
                serde_json::json!({"query": query, "path": "."}),
            )
            .await
            .unwrap();
        assert!(
            grep.output.contains(expected_path),
            "query {query} must match in {expected_path}; got: {:?}",
            grep.output
        );
    }

    // The explicit narrowing lever still restricts.
    let grep = GrepTool
        .execute(
            ctx.clone(),
            serde_json::json!({"query": "2500", "path": ".", "extensions": ["log"]}),
        )
        .await
        .unwrap();
    assert!(
        !grep.output.contains("deploy.conf"),
        "extensions: [\"log\"] must exclude .conf; got: {:?}",
        grep.output
    );
}

#[tokio::test]
async fn grep_reports_the_total_match_count_past_the_cap() {
    // "How many X" is a first-class question: the walk counts every match
    // and stores only the first `max_results`, so a truncated result carries
    // the true total instead of forcing the model to page and hand-count.
    let dir = tempdir().unwrap();
    for file in ["count_a.txt", "count_b.txt"] {
        let body = (0..15)
            .map(|i| format!("hit line {i}\n"))
            .collect::<String>();
        fs::write(dir.path().join(file), body).unwrap();
    }
    let ctx = test_ctx(dir.path().to_path_buf());
    let grep = GrepTool
        .execute(
            ctx.clone(),
            serde_json::json!({"query": "hit", "path": ".", "max_results": 10}),
        )
        .await
        .unwrap();
    let data = grep.data.expect("grep data");
    assert_eq!(data["match_count"], serde_json::json!(30));
    assert_eq!(data["matches"].as_array().map(Vec::len), Some(10));
    assert_eq!(data["truncated"], serde_json::json!(true));
    assert!(
        grep.output.contains("30 matches total — showing first 10"),
        "the total must ride the wire view; got: {:?}",
        grep.output
    );

    // Under the cap the count equals the shown matches and no footer appears.
    let small = GrepTool
        .execute(
            ctx.clone(),
            serde_json::json!({"query": "hit line 3", "path": ".", "max_results": 50}),
        )
        .await
        .unwrap();
    let small_data = small.data.expect("grep data");
    assert_eq!(small_data["match_count"], serde_json::json!(2));
    assert_eq!(small_data["truncated"], serde_json::json!(false));
    assert!(!small.output.contains("matches total"));
}

#[test]
fn sandbox_write_path_accepts_declared_additional_roots() {
    // The roots knob: a
    // write into a declared root is accepted; the same path without the
    // declaration stays rejected with the unchanged boundary dialect.
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let root = dir.path().join("reference-repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("target.txt"), "original").unwrap();

    let roots = vec![root.clone()];
    let resolved =
        sandbox_write_path(&workspace, &roots, &root.join("target.txt"), true, false).unwrap();
    assert_eq!(resolved, root.join("target.txt").canonicalize().unwrap());

    // New files under the root (must_exist=false, nearest-existing-parent
    // walk) are accepted too.
    let created =
        sandbox_write_path(&workspace, &roots, &root.join("new.txt"), false, false).unwrap();
    assert_eq!(created, root.join("new.txt"));

    // Without the declaration the same writes still hit the boundary.
    let error =
        sandbox_write_path(&workspace, &[], &root.join("target.txt"), true, false).unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "undeclared root must stay rejected: {error}"
    );

    // A path under the workspace keeps resolving with roots declared.
    std::fs::write(workspace.join("inner.txt"), "x").unwrap();
    let resolved = sandbox_write_path(
        &workspace,
        &roots,
        &workspace.join("inner.txt"),
        true,
        false,
    );
    assert!(resolved.is_ok());
}

#[test]
fn additional_root_paths_follow_workspace_access() {
    let roots = vec![PathBuf::from("/tmp/root-a")];

    // Read-write command: roots readable and writable.
    let (reads, writes) = additional_root_paths(WorkspaceAccess::ReadWrite, &roots);
    assert_eq!(reads, roots);
    assert_eq!(writes, roots);

    // Read-only command: roots readable only — a read-only mount must not
    // gain a write grant through a declared root.
    let (reads, writes) = additional_root_paths(WorkspaceAccess::ReadOnly, &roots);
    assert_eq!(reads, roots);
    assert!(writes.is_empty());

    // No workspace access: no root grants at all.
    let (reads, writes) = additional_root_paths(WorkspaceAccess::None, &roots);
    assert!(reads.is_empty());
    assert!(writes.is_empty());
}

#[test]
#[cfg(unix)]
fn seatbelt_profile_renders_additional_roots_with_both_capabilities() {
    // The roots ride the existing extra-path rendering; pin that a declared
    // root appears as BOTH a read and a write grant in the profile string
    // (the Seatbelt builder's contract — platform-independent pure fn).
    let dir = tempdir().unwrap();
    let root = dir.path().join("reference-repo");
    std::fs::create_dir_all(&root).unwrap();
    let profile = build_macos_sandbox_profile(
        dir.path(),
        WorkspaceAccess::ReadWrite,
        dir.path().join("scratch").as_path(),
        std::slice::from_ref(&root),
        std::slice::from_ref(&root),
        false,
    );
    assert!(
        profile.contains(&root.to_string_lossy().to_string()),
        "root must be rendered: {profile}"
    );
    assert!(
        profile.contains(&format!(
            "(allow file-write* (literal \"{}\"))",
            root.display()
        )),
        "root needs a write literal: {profile}"
    );
    assert!(
        profile.contains(&format!(
            "(allow file-read* (literal \"{}\"))",
            root.display()
        )),
        "root needs a read literal: {profile}"
    );
}

#[test]
#[cfg(unix)]
fn seatbelt_profile_grants_the_repository_behind_a_linked_worktree() {
    // A swarm child's workspace is a linked worktree: its admin dir and the
    // shared object store live in the primary checkout, outside the workspace
    // grant. Without the grant every sandboxed `git` there answers
    // "fatal: not a git repository: (null)" — repo detection cannot reach the
    // pointer target — and a child cannot inspect, stage, or land its work.
    let dir = tempdir().unwrap();
    let primary = dir.path().join("primary-repo");
    let (workspace, gitdir, common_dir) = linked_worktree_fixture(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let profile = build_macos_sandbox_profile(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
    );

    for path in [&gitdir, &common_dir] {
        assert!(
            profile.contains(&format!(
                "(allow file-read* (subpath \"{}\"))",
                path.display()
            )),
            "the repository at {} must be readable: {profile}",
            path.display()
        );
        assert!(
            profile.contains(&format!(
                "(allow file-write* (subpath \"{}\"))",
                path.display()
            )),
            "staging and landing need write reach to {}: {profile}",
            path.display()
        );
    }
    // The grant stays exact: the ancestor walk above the repository is the
    // primary checkout, which the child must not be able to write.
    assert!(
        !profile.contains(&format!(
            "(allow file-write* (literal \"{}\"))",
            primary.display()
        )),
        "no write grant above the repository: {profile}"
    );
}

#[test]
#[cfg(unix)]
fn seatbelt_profile_reads_a_linked_worktree_repository_without_writing_it() {
    // A read-only command (`git status`, `git log`, `git show`) must still see
    // the repository, but gets no write reach into the shared object store.
    let dir = tempdir().unwrap();
    let (workspace, gitdir, common_dir) = linked_worktree_fixture(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let profile = build_macos_sandbox_profile(
        &workspace,
        WorkspaceAccess::ReadOnly,
        &scratch,
        &[],
        &[],
        false,
    );

    for path in [&gitdir, &common_dir] {
        assert!(
            profile.contains(&format!(
                "(allow file-read* (subpath \"{}\"))",
                path.display()
            )),
            "a read-only command still needs to read {}: {profile}",
            path.display()
        );
        assert!(
            !profile.contains(&format!(
                "(allow file-write* (subpath \"{}\"))",
                path.display()
            )),
            "a read-only command must not write {}: {profile}",
            path.display()
        );
    }
}

#[test]
fn bwrap_argv_binds_a_linked_worktree_repository_read_write() {
    // Linux parity: the read-only `/` bind already makes the repository
    // readable, so only the write half needs a bind.
    let dir = tempdir().unwrap();
    let (workspace, gitdir, common_dir) = linked_worktree_fixture(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let argv = build_bwrap_argv(
        &workspace,
        WorkspaceAccess::ReadWrite,
        &scratch,
        &[],
        &[],
        false,
        &[],
        Path::new("/bin/true"),
    );

    for path in [&gitdir, &common_dir] {
        assert!(
            argv.windows(3).any(|window| {
                window[0] == "--bind"
                    && window[1] == path.as_os_str()
                    && window[2] == path.as_os_str()
            }),
            "git needs a writable bind on {}: {argv:?}",
            path.display()
        );
    }
}

/// A linked worktree laid out the way git makes one — and the way the runtime
/// places it: the workspace outside the primary tree, the admin dir under
/// `<primary>/.git/worktrees/<name>`, a `commondir` of `../..`, and the shared
/// object store. Returns `(workspace, gitdir, common_dir)`.
fn linked_worktree_fixture(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let primary = root.join("primary-repo");
    let common_dir = primary.join(".git");
    std::fs::create_dir_all(common_dir.join("objects")).unwrap();
    let gitdir = common_dir.join("worktrees").join("child");
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    let workspace = root.join("worktrees").join("child");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join(".git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .unwrap();
    (workspace, gitdir, common_dir)
}

#[test]
fn bwrap_argv_binds_additional_roots_read_write() {
    // Linux parity: a root in extra_write_paths becomes an rw bind; bwrap is
    // a pure argv builder so this holds on any host.
    let root = PathBuf::from("/opt/reference");
    let argv = build_bwrap_argv(
        Path::new("/workspace"),
        WorkspaceAccess::ReadWrite,
        Path::new("/tmp/scratch"),
        &[],
        std::slice::from_ref(&root),
        false,
        &[],
        Path::new("/bin/true"),
    );
    let tokens: Vec<String> = argv
        .iter()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect();
    let binds: Vec<&String> = tokens
        .windows(3)
        .filter_map(|window| (window[0] == "--bind").then_some(&window[1]))
        .collect();
    assert!(
        binds
            .iter()
            .any(|bind| bind.as_str() == root.to_string_lossy()),
        "root must be an rw bind: {tokens:?}"
    );
}

#[tokio::test]
async fn process_exec_accepts_working_dir_inside_declared_root() {
    // The cwd jail accepts the workspace ∪ declared additional roots: a
    // command may run inside a root that without the declaration would read
    // as "outside workspace".
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let root = dir.path().join("reference-repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&root).unwrap();

    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(workspace, config);
    ctx.additional_workspaces = vec![root.clone()];

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "echo", "args": ["x"],
                "working_dir": root.to_string_lossy()
            }),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains('x'),
        "command ran in the root: {result:?}"
    );
}

#[tokio::test]
async fn full_access_lifts_the_write_jail() {
    // Full Access means full: with sandbox_mode = full-access (and no plan
    // hold), the write resolver's containment lifts — an outside write is
    // accepted — while plan mode still wins and the masked state stays
    // closed.
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "original").unwrap();

    let lifted = {
        let mut config = config::Config::default();
        config.security.sandbox_mode = config::SandboxMode::FullAccess;
        let ctx = test_ctx_with_config(workspace.clone(), config);
        write_jail_lifted(&ctx)
    };
    assert!(lifted, "full access without plan mode lifts the jail");

    let resolved = sandbox_write_path(&workspace, &[], &outside, true, lifted).unwrap();
    assert_eq!(resolved, outside.canonicalize().unwrap());

    // Plan mode + full access: the hold wins, containment stays.
    let held = {
        let mut config = config::Config::default();
        config.security.sandbox_mode = config::SandboxMode::FullAccess;
        let mut ctx = test_ctx_with_config(workspace.clone(), config);
        ctx.plan_mode = true;
        write_jail_lifted(&ctx)
    };
    assert!(!held, "plan mode keeps the jail up at any rung");
    let error = sandbox_write_path(&workspace, &[], &outside, true, held).unwrap_err();
    assert!(
        error.to_string().contains("outside workspace"),
        "plan-mode write outside must still hit the boundary: {error}"
    );

    // Masked state stays denied even when the jail is lifted.
    let mask = dir.path().join("operator-state");
    std::fs::create_dir_all(&mask).unwrap();
    std::fs::write(mask.join("secrets.json"), "{}").unwrap();
    let masks = vec![mask.canonicalize().unwrap()];
    let error = sandbox_read_path_with_masks(&workspace, &mask.join("secrets.json"), true, &masks)
        .unwrap_err();
    assert!(
        error.to_string().contains("masked"),
        "masked read denied: {error}"
    );
    // And the lifted write resolver denies a masked target with the
    // write-flavored dialect (feed through the twin so the mask set is
    // deterministic).
    let lifted_error = {
        let (full_path, _) = prepare_sandbox_path(&workspace, &mask.join("secrets.json")).unwrap();
        masked_state_denial(
            &masks,
            &full_path,
            Path::new("operator-state/secrets.json"),
            "writable",
        )
    };
    assert!(lifted_error.is_err(), "masked write denied even lifted");
}

#[tokio::test]
async fn full_access_write_via_edit_tool_lands_outside_workspace() {
    // Tool-level proof of the lift: `edit` (the WorkspacePatchTool engine)
    // accepts a file outside the workspace under full access, and the same
    // call under plan mode still hits the boundary.
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "original").unwrap();

    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    let ctx = test_ctx_with_config(workspace, config);

    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({"operations": [{
                "op": "update",
                "path": outside.to_string_lossy(),
                "old_text": "original",
                "new_text": "escaped"
            }]}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("outside.txt"),
        "outside update applied under full access: {}",
        result.output
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "escaped");
}

#[tokio::test]
async fn process_exec_accepts_working_dir_outside_under_full_access() {
    // The cwd jail lifts with the write jail: under full access (no plan
    // hold) a command may run in a directory outside the workspace.
    let dir = tempdir().unwrap();
    let outside = dir.path().parent().unwrap().to_path_buf();

    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "echo", "args": ["x"],
                "working_dir": outside.to_string_lossy()
            }),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains('x'),
        "command ran outside: {result:?}"
    );
}

#[test]
fn seatbelt_profile_includes_darwin_user_temp_and_cache_write_grants() {
    // Apple toolchain shims (xcrun) write their cache databases to the
    // Darwin per-user temp dir — the kernel-provided one, NOT $TMPDIR — so
    // the profile must carry read+write grants for both getconf-resolved
    // dirs in both spellings (/var/... and the canonical /private/var/...).
    // Tolerant when getconf or the Darwin keys are unavailable (non-macOS):
    // the builder must still produce a profile, just without the grants.
    let dir = tempdir().unwrap();
    let profile = build_macos_sandbox_profile(
        dir.path(),
        WorkspaceAccess::ReadOnly,
        dir.path().join("scratch").as_path(),
        &[],
        &[],
        false,
    );

    let mut checked = 0;
    for key in ["DARWIN_USER_TEMP_DIR", "DARWIN_USER_CACHE_DIR"] {
        let Ok(output) = std::process::Command::new("getconf").arg(key).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let resolved = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if resolved.is_empty() {
            continue;
        }
        checked += 1;
        assert!(
            profile.contains(&format!("(allow file-write* (literal \"{resolved}\"))")),
            "{key} ({resolved}) needs a write literal: {profile}"
        );
        assert!(
            profile.contains(&format!("(allow file-read* (literal \"{resolved}\"))")),
            "{key} ({resolved}) needs a read literal: {profile}"
        );
        // The canonicalized twin spelling — seatbelt enforces the canonical
        // kernel path, so the /var spelling alone never matches.
        if let Ok(canonical) = Path::new(resolved.as_str()).canonicalize() {
            if canonical.as_os_str() != resolved.as_str() {
                assert!(
                    profile.contains(&canonical.to_string_lossy().to_string()),
                    "canonical spelling {} must be granted: {profile}",
                    canonical.display()
                );
            }
        }
    }
    if checked == 0 {
        eprintln!("skipping grant assertions: getconf DARWIN_USER_* unavailable here");
    }
}

/// The sandboxed child environment carries the operator's machine facts and
/// the invoking user's identity: `[security] extra_child_env` lands in every
/// child (a DEVELOPER_DIR-class fact the operator declares once instead of
/// the agent rediscovering it per session), and USER/LOGNAME are derived
/// from the host process — the child env is built from `env_clear`, so
/// identity-probing tools (`xcodegen` hard-aborts without `USER`) saw an
/// anonymous environment before this.
#[tokio::test]
async fn test_process_exec_child_env_carries_machine_facts_and_identity() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.extra_child_env.insert(
        "OXAGENT_TEST_MACHINE_FACT".to_string(),
        "present".to_string(),
    );
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "printenv",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadWrite,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({ "command": "printenv" }))
        .await
        .unwrap();
    assert!(result.error.is_none(), "{}", result.output);
    assert!(
        result.output.contains("OXAGENT_TEST_MACHINE_FACT=present"),
        "configured machine fact missing from child env:\n{}",
        result.output
    );
    assert!(
        result.output.contains("USER="),
        "child env has no USER identity:\n{}",
        result.output
    );
}

/// A full-access child is the host, so it carries the operator's declared
/// machine facts too. Before this, the curated host allowlist was the whole
/// environment: `[security] extra_child_env` reached every *sandboxed* child
/// but was dropped at full access — the one rung where a session is doing the
/// heaviest toolchain work — so a model that had been told `DEVELOPER_DIR` was
/// configured still had to hand-wrap every command in `env VAR=… cmd` to set
/// it. That wrapper then matched no policy rule, which is the second half of
/// the same jank.
#[tokio::test]
async fn test_process_exec_full_access_child_env_carries_machine_facts() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    config.security.extra_child_env.insert(
        "OXAGENT_TEST_MACHINE_FACT".to_string(),
        "present".to_string(),
    );
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);

    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({ "command": "printenv" }))
        .await
        .unwrap();
    assert!(result.error.is_none(), "{}", result.output);
    assert!(
        result.output.contains("OXAGENT_TEST_MACHINE_FACT=present"),
        "configured machine fact missing from full-access child env:\n{}",
        result.output
    );
}

/// A full-access child sees the host's real `HOME`, so it sees the host's
/// gitconfig too — and on a machine that has none, git refuses its own
/// auto-detected address (a host name carrying no domain) and answers
/// "Author identity unknown". Every `git commit` the agent ran in that
/// situation died on it: 6 occurrences across 5 full-access sessions before
/// this test existed. The fallback is `EMAIL`, git's own lowest-precedence
/// email source — a configured `user.email` still wins, so it can never
/// misattribute a commit the operator could already make.
#[test]
fn full_access_child_env_carries_a_git_identity_fallback() {
    let expected = std::env::var("EMAIL").unwrap_or_else(|_| GIT_FALLBACK_EMAIL.to_string());

    let mut command = std::process::Command::new("/bin/sh");
    prepare_host_environment(&mut command, &[], &[]).unwrap();
    let composed: Vec<(String, Option<String>)> = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();

    assert_eq!(
        composed
            .iter()
            .find(|(key, _)| key == "EMAIL")
            .and_then(|(_, value)| value.clone()),
        Some(expected),
        "a full-access child must carry a git identity fallback, or every \
         commit in a repo without one dies on 'Author identity unknown'"
    );
}

/// The fallback is a *fallback*, not an override: a host that declares its own
/// identity keeps it, and an operator's `[security] extra_child_env`
/// declaration outranks both.
#[test]
fn full_access_git_identity_fallback_yields_to_declarations() {
    let declared = ("EMAIL".to_string(), "operator@example.com".to_string());
    let configured = vec![declared.clone()];
    let mut command = std::process::Command::new("/bin/sh");
    prepare_host_environment(&mut command, &[], &configured).unwrap();
    let composed: Vec<(String, Option<String>)> = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(
        composed
            .iter()
            .find(|(key, _)| key == "EMAIL")
            .and_then(|(_, value)| value.clone()),
        Some(declared.1.clone()),
        "an operator-declared identity must outrank the built-in fallback"
    );
    assert!(
        config::SECURITY_OWNED_ENV.contains(&"EMAIL"),
        "the host-exec builder sets EMAIL unconditionally, so it must be \
         reserved against a silent override"
    );
}

/// The same fallback, proven through the real spawn path rather than a
/// composed command: a full-access `printenv EMAIL` reports the identity the
/// agent would actually commit under.
#[tokio::test]
async fn test_process_exec_full_access_child_reports_git_identity() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    let ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    let expected = std::env::var("EMAIL").unwrap_or_else(|_| GIT_FALLBACK_EMAIL.to_string());

    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({ "command": "printenv", "args": ["EMAIL"] }),
        )
        .await
        .unwrap();
    assert!(result.error.is_none(), "{}", result.output);
    assert!(
        result.output.contains(&expected),
        "full-access child must report a commit identity, expected {expected}:\n{}",
        result.output
    );
}

/// The end-to-end claim, proven through the real tool: in a repo with no
/// identity anywhere — an empty global config and no system config, which is
/// what a machine without a `~/.gitconfig` hands a full-access child — a
/// `git commit` now lands instead of dying on "Author identity unknown".
#[tokio::test]
async fn test_process_exec_full_access_git_commit_lands_without_a_host_identity() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "content\n").unwrap();
    let mut config = config::Config::default();
    config.security.allow_full_access_land = true;
    let ctx = full_access_ctx(dir.path().to_path_buf(), config);

    for args in [vec!["init", "-q"], vec!["add", "tracked.txt"]] {
        let outcome = ProcessExecTool
            .execute(
                ctx.clone(),
                serde_json::json!({"command": "git", "args": args}),
            )
            .await
            .unwrap();
        assert!(
            outcome.error.is_none(),
            "git {args:?} failed: {}",
            outcome.output
        );
    }

    // A host with no `user.name` gets the seeded name fallback, so hiding
    // global/system config too leaves no config identity anywhere and proves
    // the fallback lands the commit. A host that *does* declare `user.name`
    // keeps it by design, so commit against that real host config there.
    let result = if fallback_git_name(host_git_user_name().as_deref()).is_some() {
        ProcessExecTool
            .execute(
                ctx,
                serde_json::json!({
                    "command": "env",
                    "args": [
                        "GIT_CONFIG_GLOBAL=/dev/null",
                        "GIT_CONFIG_NOSYSTEM=1",
                        "git", "commit", "-m", "agent commit",
                    ],
                }),
            )
            .await
            .unwrap()
    } else {
        ProcessExecTool
            .execute(
                ctx,
                serde_json::json!({
                    "command": "git", "args": ["commit", "-m", "agent commit"],
                }),
            )
            .await
            .unwrap()
    };

    assert!(
        result.error.is_none(),
        "a full-access commit must not die on author identity: {}",
        result.output
    );
    assert!(
        !result.output.contains("Author identity unknown"),
        "the identity fallback did not reach the child: {}",
        result.output
    );
}

/// The `env` trampoline is transparent to what runs, so the policy must judge
/// the command it wraps. Judging the wrapper left the call unmatched: under
/// `unattended` that is a hard denial (no operator to float to), and under
/// `prompt` it is a maximally permissive float — read-write workspace plus
/// network, for what may be a read-only inspection. Both halves are asserted
/// here, because the fix must not become a way to smuggle an unlisted command
/// past the policy.
#[tokio::test]
async fn test_process_exec_env_trampoline_is_judged_by_the_inner_command() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config);
    ctx.command_policy = Some(shared::command_policy::CommandPolicy(vec![
        shared::command_policy::CommandRule::new(
            "echo",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]));

    let result = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({
                "command": "env",
                "args": ["OXAGENT_TEST_TRAMPOLINE=set", "echo", "env-wrapped-ok"],
            }),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("env-wrapped-ok"),
        "env-wrapped allowed command did not run:\n{}",
        result.output
    );

    // The wrapper is not a loophole: a command the policy does not list is
    // still denied, and the rejection names the command that would have run.
    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({
                "command": "env",
                "args": ["OXAGENT_TEST_TRAMPOLINE=set", "printenv"],
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("printenv"), "{error}");
    assert!(
        !error.contains("'env "),
        "rejection should name the effective command, not the wrapper: {error}"
    );
}

#[test]
fn read_root_operands_are_accepted_for_read_only_commands() {
    // The shape: `diff <ws-file> /Applications/Xcode.app/.../module.swiftinterface`
    // was rejected even though `diff` is read-only and the file tools read
    // that path freely — the arg check was aligned with the write mount, not
    // the read surface. A declared `[security] sandbox_read_roots` entry now
    // validates as a read-only operand while everything else stays jailed.
    let ws = validation_workspace();
    let root = tempdir().unwrap();
    std::fs::write(root.path().join("module.swiftinterface"), "x").unwrap();
    // The declared root reaches this check through the same resolution the exec
    // path uses (`SecurityConfig::resolved_sandbox_read_roots`), which
    // canonicalizes the operator's spelling: the operand below is canonicalized
    // too, so a raw tempdir path — the `/var` spelling where the kernel path is
    // `/private/var` — misses the root and leaves this contract unpinned off
    // Linux instead of testing it.
    let security = config::SecurityConfig {
        sandbox_read_roots: vec![root.path().to_string_lossy().into_owned()],
        ..config::SecurityConfig::default()
    };
    let roots = security.resolved_sandbox_read_roots();
    let ws_file = ws.path().join("file.txt").to_string_lossy().into_owned();
    let root_file = root
        .path()
        .join("module.swiftinterface")
        .to_string_lossy()
        .into_owned();

    let access = CommandAccess::WorkspaceReadOnly;
    // Without the root declared: that shape is rejected.
    assert!(
        validate_args(
            "diff",
            &[ws_file.clone(), root_file.clone()],
            ws.path(),
            access
        )
        .is_err(),
        "an undeclared outside-workspace operand must stay rejected"
    );
    // With the root declared, the same command validates.
    assert!(
        super::process::validate_args_in_dir(
            "diff",
            &[ws_file, root_file],
            ws.path(),
            &[],
            &roots,
            ws.path(),
            access
        )
        .is_ok(),
        "a declared read root accepts read-only operands"
    );

    // Outside both the workspace and the declared root: still rejected, with
    // the levers named.
    let other = tempdir().unwrap();
    std::fs::write(other.path().join("x.txt"), "x").unwrap();
    let outside = other.path().join("x.txt").to_string_lossy().into_owned();
    let error = super::process::validate_args_in_dir(
        "cat",
        &[outside],
        ws.path(),
        &[],
        &roots,
        ws.path(),
        access,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("sandbox_read_roots") && error.contains("additional workspace"),
        "the rejection must name both levers: {error}"
    );
}

#[test]
fn path_commands_are_admitted_by_the_file_they_name() {
    // A path-shaped command names a file, so the file is the access identity:
    // it is admitted when the resolved path is executable and sits inside a
    // sandbox tree — a writable root (the workspace, resolved against the
    // working directory the sandbox already jails) or an operator-declared
    // `[security] sandbox_read_roots` entry. Shape alone rejects nothing,
    // because `execvp` has no PATH entry for `scripts/check-worktree.sh`.
    let ws = validation_workspace();
    let root = tempdir().unwrap();
    let binary = root.path().join("simctl");
    std::fs::write(&binary, "#!/bin/sh\n").unwrap();
    make_executable(&binary);
    let roots = vec![root.path().canonicalize().unwrap()];
    let working_dir = ws.path().canonicalize().unwrap();
    let write_roots = vec![working_dir.clone()];
    let absolute = binary.to_string_lossy().into_owned();

    // Undeclared read root: rejected, with the lever named (a model that reads
    // only "not in the safe allowlist" retries shapes that cannot succeed).
    let error = validate_command_with_roots(&absolute, ws.path(), &working_dir, &write_roots, &[])
        .unwrap_err()
        .to_string();
    assert!(error.contains("sandbox_read_roots"), "{error}");

    // Declared: admitted at the read-write rung — the binary's argv is
    // unreadable to the arg check, so the approval gate prices the call.
    assert_eq!(
        validate_command_with_roots(&absolute, ws.path(), &working_dir, &write_roots, &roots)
            .unwrap(),
        CommandAccess::WorkspaceReadWrite
    );

    // A workspace-relative script resolves against the working directory, so
    // the same file is admitted without declaring anything: the cwd jail
    // already confines what a relative path can reach.
    let script = ws.path().join("scripts/check-worktree.sh");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    make_executable(&script);
    for spelling in ["scripts/check-worktree.sh", "./scripts/check-worktree.sh"] {
        assert_eq!(
            validate_command_with_roots(spelling, ws.path(), &working_dir, &write_roots, &[])
                .unwrap(),
            CommandAccess::WorkspaceReadWrite,
            "{spelling} must be admitted by the file it names"
        );
    }

    // A missing file is a miss, not a boundary complaint: the message names
    // the path it tried.
    let error = validate_command_with_roots(
        "scripts/absent.sh",
        ws.path(),
        &working_dir,
        &write_roots,
        &[],
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("names no file"), "{error}");

    // A script the model wrote but never chmod'ed is runnable through its
    // interpreter, so the rejection says so instead of leaving a dead end.
    let plain = ws.path().join("scripts/plain.sh");
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = validate_command_with_roots(
            "scripts/plain.sh",
            ws.path(),
            &working_dir,
            &write_roots,
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("not executable"), "{error}");
        assert!(error.contains("bash"), "{error}");
    }

    // A path outside every declared root stays rejected, even with roots set.
    let other = tempdir().unwrap();
    let outside = other.path().join("evil");
    std::fs::write(&outside, "#!/bin/sh\n").unwrap();
    make_executable(&outside);
    let error = validate_command_with_roots(
        &outside.to_string_lossy(),
        ws.path(),
        &working_dir,
        &write_roots,
        &roots,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("outside the workspace"), "{error}");

    // Plain names keep the allowlist rules untouched.
    assert!(
        validate_command_with_roots("git", ws.path(), &working_dir, &write_roots, &roots).is_ok()
    );
    assert!(
        validate_command_with_roots("rm", ws.path(), &working_dir, &write_roots, &roots).is_err()
    );
}

/// The executable bit is part of a path-shaped command's admission; the write
/// tools cannot set a mode, so tests set it directly.
fn make_executable(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[test]
fn resolve_command_path_from_resolves_relative_scripts() {
    // PATH holds no directory named `scripts`, so a path-shaped command must
    // resolve against the working directory or it resolves nowhere at all.
    let dir = tempdir().unwrap();
    let script = dir.path().join("scripts/probe.sh");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    make_executable(&script);

    let resolved = resolve_command_path_from(&[], "scripts/probe.sh", dir.path())
        .expect("a relative script resolves against the working directory");
    assert_eq!(resolved, script.canonicalize().unwrap());
    let resolved = resolve_command_path_from(&[], "./scripts/probe.sh", dir.path()).unwrap();
    assert_eq!(resolved, script.canonicalize().unwrap());
    let resolved = resolve_command_path_from(&[], script.to_str().unwrap(), dir.path()).unwrap();
    assert_eq!(resolved, script.canonicalize().unwrap());

    // A miss names the file it looked for; a non-executable file names the
    // interpreter route.
    let error = resolve_command_path_from(&[], "scripts/gone.sh", dir.path())
        .unwrap_err()
        .to_string();
    assert!(error.contains("names no file"), "{error}");
    let plain = dir.path().join("scripts/plain.sh");
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = resolve_command_path_from(&[], "scripts/plain.sh", dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not executable"), "{error}");
    }
}

#[tokio::test]
async fn full_access_runs_a_path_shaped_command() {
    // Full Access is the operator's own terminal: a script named by path runs.
    // The old plain-name guard refused `scripts/probe.sh` there while admitting
    // `bash -c "<anything>"` and every destructive plain name — it cost the
    // legitimate call and stopped nothing.
    let dir = tempdir().unwrap();
    let workspace = dir.path().to_path_buf();
    // Windows CreateProcess cannot execute `.sh` directly; a `.bat` script is
    // wrapped by Rust std through `cmd.exe /C` on a non-verbatim path.
    let (relative_script, script_body): (&str, &str) = if cfg!(target_os = "windows") {
        ("scripts/probe.bat", "@echo off\r\necho ran-path-shaped\r\n")
    } else {
        ("scripts/probe.sh", "#!/bin/sh\nprintf ran-path-shaped\n")
    };
    let script = workspace.join(relative_script);
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, script_body).unwrap();
    make_executable(&script);

    let ctx = full_access_ctx(workspace.clone(), config::Config::default());
    let spellings = [relative_script.to_string(), format!("./{relative_script}")];
    for spelling in &spellings {
        let result = ProcessExecTool
            .execute(
                ctx.clone(),
                serde_json::json!({"command": spelling, "args": []}),
            )
            .await
            .unwrap_or_else(|error| panic!("full access must run {spelling}: {error}"));
        assert!(
            result.output.contains("ran-path-shaped"),
            "{spelling} must run: {} / {:?}",
            result.output,
            result.error
        );
    }
    let absolute = script.to_string_lossy().into_owned();
    let result = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": absolute, "args": []}),
        )
        .await
        .expect("an absolute path runs too");
    assert!(
        result.output.contains("ran-path-shaped"),
        "{}",
        result.output
    );

    // What still bounds the rung: an empty command, and a path that names no
    // file (the message says which file it looked for).
    let error = ProcessExecTool
        .execute(ctx.clone(), serde_json::json!({"command": "", "args": []}))
        .await
        .expect_err("an empty command is a malformed call");
    assert!(
        error.to_string().contains("must name an executable"),
        "{error}"
    );
    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "scripts/absent.sh", "args": []}),
        )
        .await
        .expect_err("a missing file is not an executable");
    assert!(error.to_string().contains("names no file"), "{error}");
}

#[test]
fn sandbox_profile_grants_declared_read_roots_as_read_only() {
    // The profile side: a declared read root gets `file-read*` (and
    // only that — a read root never widens writes).
    let profile = build_macos_sandbox_profile(
        Path::new("/tmp/ws"),
        WorkspaceAccess::None,
        Path::new("/tmp/scratch"),
        &[std::path::PathBuf::from("/Reference/SDK")],
        &[],
        false,
    );
    assert!(
        profile.contains("(allow file-read* (literal \"/Reference/SDK\"))"),
        "the declared read root must be literally readable: {profile}"
    );
    assert!(
        profile.contains("(allow file-read* (subpath \"/Reference/SDK\"))"),
        "the declared read root's descendants must be readable"
    );
    assert!(
        !profile.contains("(allow file-write* (literal \"/Reference/SDK\"))"),
        "a read root must never carry a write grant"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn guarded_command_carries_configured_read_roots_into_the_profile() {
    // The wiring: `[security] sandbox_read_roots` in the live config flows
    // through build_guarded_command into the sandbox profile the child
    // actually runs under.
    let ws = tempdir().unwrap();
    let root = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    let mut config = config::Config::default();
    config.security.sandbox_read_roots = vec![root.path().to_string_lossy().into_owned()];
    let ctx = test_ctx_with_config(ws.path().to_path_buf(), config);

    let command = build_guarded_command(
        &ctx,
        Path::new("/bin/ls"),
        &[],
        ws.path(),
        &GuardedExecOptions::default(),
        scratch.path(),
    )
    .expect("guarded command builds");
    let rendered = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        rendered.contains(root.path().to_str().unwrap()),
        "the profile must carry the declared read root: {rendered}"
    );
}

#[tokio::test]
async fn read_marks_spool_sourced_results() {
    // The read tool's mark is what lets the truncation sites serve a spool read
    // past the inline cap; ordinary reads keep their data payload unchanged, so
    // nothing else about a read result's shape moves.
    let dir = tempdir().unwrap();
    let spool_file = dir.path().join(".oxagent/spool/s1/call-1.txt");
    std::fs::create_dir_all(spool_file.parent().unwrap()).unwrap();
    std::fs::write(&spool_file, "spooled full output").unwrap();
    std::fs::write(dir.path().join("src.txt"), "ordinary\n").unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());

    let spool_read = ReadTool
        .execute(
            ctx.clone(),
            serde_json::json!({"path": ".oxagent/spool/s1/call-1.txt"}),
        )
        .await
        .unwrap();
    assert_eq!(
        spool_read.data.as_ref().unwrap()["spool_source"],
        serde_json::json!(true),
        "a workspace-relative spool read must be marked"
    );

    let absolute = ReadTool
        .execute(
            ctx.clone(),
            serde_json::json!({"path": spool_file.to_string_lossy()}),
        )
        .await
        .unwrap();
    assert_eq!(
        absolute.data.as_ref().unwrap()["spool_source"],
        serde_json::json!(true),
        "an absolute spool path marks identically"
    );

    let ordinary = ReadTool
        .execute(ctx, serde_json::json!({"path": "src.txt"}))
        .await
        .unwrap();
    assert!(
        ordinary
            .data
            .as_ref()
            .unwrap()
            .get("spool_source")
            .is_none(),
        "an ordinary read stays unmarked"
    );
}

// ─── enforce_external_mutation_approval (MCP mutation opt-in gate) ─────────

/// Stub broker that records whether it was consulted and answers with a
/// fixed status — the deterministic stand-in for the DB-poll broker the
/// runner wires into `ToolContext` for real runs.
#[derive(Debug)]
struct CountingBroker {
    status: shared::types::AgentCommandApprovalStatus,
    calls: std::sync::atomic::AtomicUsize,
}

impl CountingBroker {
    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl crate::tool_context::ToolApprovalBroker for CountingBroker {
    async fn request_command_approval(
        &self,
        mut approval: shared::types::AgentCommandApproval,
    ) -> shared::error::Result<shared::types::AgentCommandApproval> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        approval.status = self.status;
        Ok(approval)
    }
}

fn ctx_with_mutation_broker(
    policy: config::ApprovalPolicy,
    status: shared::types::AgentCommandApprovalStatus,
) -> (ToolContext, Arc<CountingBroker>) {
    let mut config = config::Config::default();
    config.security.approval_policy = policy;
    let mut ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
    let broker = Arc::new(CountingBroker {
        status,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    ctx.approval_broker = Some(broker.clone() as Arc<dyn crate::tool_context::ToolApprovalBroker>);
    (ctx, broker)
}

/// The keystone regression: under `prompt` policy an opaque external
/// mutation (a mutating MCP server's tool) must pause for approval, and a
/// denied decision must fail the call.
#[tokio::test]
async fn full_access_patch_requires_approval_for_instruction_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
    let broker = Arc::new(CountingBroker {
        status: shared::types::AgentCommandApprovalStatus::Denied,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    ctx.approval_broker = Some(broker.clone());
    for path in [
        "AGENTS.md",
        "SKILL.md",
        // The injector reads `.cursorrules` as instructions (root fallback and
        // per-directory), so a write to it changes standing orders exactly like
        // AGENTS.md does. It is durable by name because both sides read
        // `shared::instructions`, not because either keeps its own list.
        ".cursorrules",
        "src/.cursorrules",
        ".oxagent/project-memory.md",
        "ordinary.txt",
    ] {
        let result = WorkspacePatchTool
            .execute(
                ctx.clone(),
                serde_json::json!({
                    "operations": [{"op": "create", "path": path, "content": "test fixture"}]
                }),
            )
            .await;
        assert_eq!(result.is_ok(), path == "ordinary.txt", "{result:?}");
        assert_eq!(dir.path().join(path).exists(), path == "ordinary.txt");
    }
    assert_eq!(broker.calls(), 5);
}

/// The audit half: an approved durable write stamps the machine-readable
/// paths the flight receipt folds into its standing-instruction trail, so the
/// change stays visible after the fact. Ordinary writes carry no such key.
#[tokio::test]
async fn approved_instruction_write_stamps_durable_paths_on_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
    ctx.approval_broker = Some(Arc::new(CountingBroker {
        status: shared::types::AgentCommandApprovalStatus::Approved,
        calls: std::sync::atomic::AtomicUsize::new(0),
    }));
    let durable = WorkspacePatchTool
        .execute(
            ctx.clone(),
            serde_json::json!({
                "operations": [{"op": "create", "path": "AGENTS.md", "content": "rules"}]
            }),
        )
        .await
        .expect("an approved instruction write proceeds");
    assert_eq!(
        durable.data.as_ref().unwrap()["durable_instruction_paths"],
        serde_json::json!(["AGENTS.md"])
    );
    let ordinary = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({
                "operations": [{"op": "create", "path": "notes.txt", "content": "notes"}]
            }),
        )
        .await
        .expect("an ordinary write proceeds");
    assert!(
        ordinary
            .data
            .as_ref()
            .unwrap()
            .get("durable_instruction_paths")
            .is_none(),
        "an ordinary write is not a standing-instruction change"
    );
}

/// A repository's primary checkout owns its instruction files: the write is
/// refused with the way forward — a linked worktree branch and a pull request —
/// not parked on an approval, and the file is never touched. A `.git` file
/// that is not a worktree pointer (a submodule) reads as the stricter case.
#[tokio::test]
async fn instruction_writes_in_a_primary_checkout_are_refused_with_the_pr_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    let submodule = tempfile::tempdir().unwrap();
    std::fs::write(
        submodule.path().join(".git"),
        format!("gitdir: {}/.git/modules/child", dir.path().display()),
    )
    .unwrap();
    for (shape, workspace) in [
        ("directory", dir.path()),
        ("submodule-pointer", submodule.path()),
    ] {
        let mut ctx = test_ctx_with_config(workspace.to_path_buf(), config::Config::default());
        ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
        ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
        let broker = Arc::new(CountingBroker {
            status: shared::types::AgentCommandApprovalStatus::Approved,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        ctx.approval_broker = Some(broker.clone());
        let result = WorkspacePatchTool
            .execute(
                ctx,
                serde_json::json!({
                    "operations": [{"op": "create", "path": "AGENTS.md", "content": "rules"}]
                }),
            )
            .await;
        let message = format!("{result:?}");
        assert!(result.is_err(), "{shape}: {message}");
        assert!(
            message.contains("pull request") && message.contains("worktree"),
            "{shape}: the refusal must name the way forward: {message}"
        );
        assert!(
            !workspace.join("AGENTS.md").exists(),
            "{shape}: the instruction file must stay untouched"
        );
        assert_eq!(
            broker.calls(),
            0,
            "{shape}: a refusal is not an approval prompt"
        );
    }
}

/// A linked worktree is the pull-request vehicle: an instruction write there
/// rides the ordinary patch approval — no operator decision, no queue — and the
/// result still stamps the durable paths the flight receipt reports.
#[tokio::test]
async fn instruction_writes_in_a_linked_worktree_ride_the_branch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".git"),
        format!("gitdir: {}/.git/worktrees/branch-a", dir.path().display()),
    )
    .unwrap();
    let mut ctx = test_ctx_with_config(dir.path().to_path_buf(), config::Config::default());
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
    let broker = Arc::new(CountingBroker {
        status: shared::types::AgentCommandApprovalStatus::Approved,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    ctx.approval_broker = Some(broker.clone());
    let result = WorkspacePatchTool
        .execute(
            ctx,
            serde_json::json!({
                "operations": [{"op": "create", "path": "AGENTS.md", "content": "rules"}]
            }),
        )
        .await
        .expect("a worktree-branch instruction write proceeds");
    assert_eq!(
        result.data.as_ref().unwrap()["durable_instruction_paths"],
        serde_json::json!(["AGENTS.md"])
    );
    assert_eq!(broker.calls(), 0, "the branch's pull request is the review");
    assert!(dir.path().join("AGENTS.md").exists());
}

/// The venue classifier on its own: `.git` as a directory is the primary
/// checkout, a `worktrees/` pointer is a linked branch, no `.git` at all (and
/// the personal instruction surfaces, wherever they sit) keep the operator
/// decision.
#[test]
fn durable_write_venue_reads_the_checkout_shape() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        durable_write_venue(&dir.path().join("AGENTS.md"), None),
        DurableWriteVenue::OperatorDecision,
        "no enclosing repository: a pull request cannot carry the change"
    );
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    assert_eq!(
        durable_write_venue(&repo.join("src").join("AGENTS.md"), None),
        DurableWriteVenue::PrimaryCheckout,
        "a nested durable file is classified by the checkout that owns it"
    );
    let worktree = dir.path().join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(
        worktree.join(".git"),
        format!("gitdir: {}/.git/worktrees/branch-a", dir.path().display()),
    )
    .unwrap();
    assert_eq!(
        durable_write_venue(&worktree.join("AGENTS.md"), None),
        DurableWriteVenue::WorktreeBranch
    );
    assert_eq!(
        durable_write_venue(&repo.join(".oxagent").join("project-memory.md"), None),
        DurableWriteVenue::OperatorDecision,
        "project memory is the agent's own notes, never PR material"
    );
    let tier = dir.path().join("home").join("AGENTS.md");
    assert_eq!(
        durable_write_venue(&tier, Some(&tier)),
        DurableWriteVenue::OperatorDecision,
        "the configured user tier keeps the operator decision wherever it lives"
    );
}

#[tokio::test]
async fn external_mutation_denied_gates_under_prompt_policy() {
    let (ctx, broker) = ctx_with_mutation_broker(
        config::ApprovalPolicy::Prompt,
        shared::types::AgentCommandApprovalStatus::Denied,
    );
    let result = enforce_external_mutation_approval(&ctx, "mcp__notes__write", "write note").await;
    assert!(
        result.is_err(),
        "a denied external mutation must fail the tool call"
    );
    assert_eq!(
        broker.calls(),
        1,
        "the broker must be consulted exactly once"
    );
}

#[tokio::test]
async fn external_mutation_approved_passes_under_prompt_policy() {
    let (ctx, broker) = ctx_with_mutation_broker(
        config::ApprovalPolicy::Prompt,
        shared::types::AgentCommandApprovalStatus::Approved,
    );
    enforce_external_mutation_approval(&ctx, "mcp__notes__write", "write note")
        .await
        .expect("approved external mutation passes");
    assert_eq!(broker.calls(), 1);
}

/// The shell column: `workspace` policy still pauses an *opaque* external
/// mutation (the wrapper cannot validate what the server writes — no
/// path-safety check exists for an arbitrary stdio child). This differs
/// from `enforce_patch_approval`, where `workspace` auto-grants because
/// the engine has already validated the write stays in the workspace.
#[tokio::test]
async fn external_mutation_gates_under_workspace_policy() {
    let (ctx, broker) = ctx_with_mutation_broker(
        config::ApprovalPolicy::Workspace,
        shared::types::AgentCommandApprovalStatus::Denied,
    );
    let result = enforce_external_mutation_approval(&ctx, "mcp__notes__write", "write note").await;
    assert!(
        result.is_err(),
        "workspace policy must still gate the opaque mutation"
    );
    assert_eq!(broker.calls(), 1);
}

#[tokio::test]
async fn external_mutation_auto_grants_under_unattended_without_broker() {
    // Under `unattended` the gate must not even require a broker (permission
    // passing — the same contract `enforce_execution_approval` has).
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
    enforce_external_mutation_approval(&ctx, "mcp__notes__write", "write note")
        .await
        .expect("unattended auto-grants without a broker");
}

#[tokio::test]
async fn external_mutation_without_broker_errors_under_prompt_policy() {
    // No broker wired into the context (a run with no approval surface)
    // must fail closed under `prompt`, never silently proceed.
    let mut config = config::Config::default();
    config.security.approval_policy = config::ApprovalPolicy::Prompt;
    let ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
    let result = enforce_external_mutation_approval(&ctx, "mcp__notes__write", "write note").await;
    assert!(
        result.is_err(),
        "missing broker must fail closed, not silently approve"
    );
}

// ---- Background process jobs (`process_exec { background: true }`) ----

fn bg_ctx(
    workspace: std::path::PathBuf,
    config: config::Config,
) -> (ToolContext, std::sync::Arc<crate::ProcessJobRegistry>) {
    let registry = std::sync::Arc::new(crate::ProcessJobRegistry::new());
    let mut ctx = test_ctx_with_config(workspace, config);
    ctx.process_jobs = Some(registry.clone());
    (ctx, registry)
}

fn exec_prefixes() -> config::Config {
    let mut c = config::Config::default();
    c.security.approved_command_prefixes = vec!["sleep".to_string(), "echo".to_string()];
    c
}

#[tokio::test]
async fn f13_unknown_job_lists_only_live_jobs_owned_by_this_session() {
    let dir = tempdir().unwrap();
    let (ctx, _) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let (other, _) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let launch = |ctx, command, args| async move {
        let result = ProcessExecTool
            .execute(
                ctx,
                serde_json::json!({"command": command, "args": args, "background": true}),
            )
            .await
            .unwrap();
        result.data.unwrap()["background_job_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let terminal = launch(ctx.clone(), "echo", ["finished"]).await;
    let status = ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({"job_id": terminal, "action": "wait", "timeout_seconds": 5}),
        )
        .await
        .unwrap();
    assert_eq!(status.data.unwrap()["state"], "exited");
    let live = launch(ctx.clone(), "sleep", ["30"]).await;
    let foreign = launch(other.clone(), "sleep", ["30"]).await;
    for action in ["status", "wait", "kill"] {
        let error = ProcessControlTool
            .execute(
                ctx.clone(),
                serde_json::json!({"job_id": "bj_missing", "action": action}),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(&live), "{action}: {error}");
        assert!(
            !error.contains(&terminal) && !error.contains(&foreign),
            "{action}: {error}"
        );
    }
}

#[tokio::test]
async fn f13_git_failure_names_the_effective_working_directory() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let cwd = workspace.join("not-a-repo");
    std::fs::create_dir(&cwd).unwrap();
    let mut ctx = test_ctx(workspace);
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    let result = ProcessExecTool
        .execute(ctx, serde_json::json!({"command": "git", "args": ["ls-files"], "working_dir": "not-a-repo"}))
        .await
        .unwrap();
    assert!(result.error.is_some(), "{:?}", result);
    let expected_cwd = clean_display_path(&cwd);
    assert!(result.output.contains(&expected_cwd), "{}", result.output);
    assert!(
        result.output.contains("not a git repository"),
        "{}",
        result.output
    );
}

#[test]
fn f13_exec_description_points_confined_children_at_tmpdir() {
    let description = ProcessExecTool.schema().description;
    assert!(
        description.contains("$TMPDIR") && description.contains("os.tmpdir()"),
        "{description}"
    );
}

/// A wave covers a read batch, so a lone blocked call is the wall clock a run
/// spends; the launch parameter and both prose descriptions must say when to
/// background and that reads belong in the same response as the collect.
#[test]
fn background_surface_teaches_launch_then_work_then_collect() {
    // Both prose surfaces are Markdown files, so a reflow can put a newline
    // inside a taught phrase. Compare unwrapped text so copy edits stay about
    // content rather than line width.
    fn prose(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
    let exec = ProcessExecTool.schema();
    let launch = exec.parameters["properties"]["background"]["description"]
        .as_str()
        .expect("background carries a description");
    assert!(
        launch.contains("anything slow") && launch.contains("keep working"),
        "{launch}"
    );
    let exec_prose = prose(&exec.description);
    assert!(
        exec_prose.contains("blocks the turn it runs in")
            && exec_prose.contains("`status` is instant"),
        "{}",
        exec.description
    );
    let control = prose(&ProcessControlTool.schema().description);
    assert!(
        control.contains("Read-only calls in the same response run")
            && control.contains("`status`"),
        "{control}"
    );
}

#[tokio::test]
async fn background_launch_returns_immediately_and_the_job_completes() {
    let dir = tempdir().unwrap();
    let (ctx, registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let started = std::time::Instant::now();
    let result = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": "sleep", "args": ["1"], "background": true}),
        )
        .await
        .unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "the launch call must return in milliseconds, not wait"
    );
    assert!(
        result.output.contains("Background job bj_"),
        "{}",
        result.output
    );
    let data = result.data.expect("launch must carry structured evidence");
    let job_id = data["background_job_id"].as_str().unwrap().to_string();
    let spool_rel = data["spool_path"].as_str().unwrap().to_string();
    assert!(
        spool_rel.starts_with(".oxagent/spool/test/bj_") && spool_rel.ends_with(".txt"),
        "{spool_rel}"
    );

    let status = registry.status(&job_id).expect("registered job");
    assert!(matches!(status.state, crate::ProcessJobState::Running));

    let collected = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({"job_id": job_id, "action": "wait", "timeout_seconds": 10}),
        )
        .await
        .unwrap();
    assert!(
        collected.output.contains("exited 0"),
        "{}",
        collected.output
    );
    assert_eq!(collected.data.unwrap()["state"], "exited");
    assert!(
        dir.path().join(&spool_rel).exists(),
        "spool file must exist"
    );
}

#[tokio::test]
async fn background_output_streams_to_the_spool() {
    let dir = tempdir().unwrap();
    let (ctx, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let result = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": "echo", "args": ["hello-from-bg"], "background": true}),
        )
        .await
        .unwrap();
    let data = result.data.expect("launch evidence");
    let spool_rel = data["spool_path"].as_str().unwrap().to_string();
    let job_id = data["background_job_id"].as_str().unwrap().to_string();
    let collected = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({"job_id": job_id, "action": "wait", "timeout_seconds": 10}),
        )
        .await
        .unwrap();
    assert!(
        collected.output.contains("exited 0"),
        "{}",
        collected.output
    );
    let spooled = std::fs::read_to_string(dir.path().join(&spool_rel)).unwrap();
    assert!(spooled.contains("hello-from-bg"), "{spooled}");
}

#[tokio::test]
async fn background_admission_matches_foreground_and_denial_spawns_nothing() {
    let dir = tempdir().unwrap();
    // The denied command must fail identically in both dispositions — the
    // admission path is shared by construction — and the background denial
    // must leave zero live jobs behind.
    let (ctx_bg, registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let background = ProcessExecTool
        .execute(
            ctx_bg,
            serde_json::json!({"command": "sudo", "args": ["ls"], "background": true}),
        )
        .await
        .unwrap_err();
    let (ctx_fg, _registry2) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let foreground = ProcessExecTool
        .execute(
            ctx_fg,
            serde_json::json!({"command": "sudo", "args": ["ls"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(background.to_string(), foreground.to_string());
    assert_eq!(
        registry.live_job_count(),
        0,
        "a denied launch spawns nothing"
    );

    // The allowed command succeeds in both dispositions.
    let (ctx_bg, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    ProcessExecTool
        .execute(
            ctx_bg,
            serde_json::json!({"command": "sleep", "args": ["0"], "background": true}),
        )
        .await
        .unwrap();
    let (ctx_fg, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    ProcessExecTool
        .execute(
            ctx_fg,
            serde_json::json!({"command": "sleep", "args": ["0"]}),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn disabled_background_jobs_reject_the_launch() {
    let dir = tempdir().unwrap();
    let mut c = exec_prefixes();
    c.agent.loop_config.background_jobs = false;
    let (ctx, registry) = bg_ctx(dir.path().to_path_buf(), c);
    let error = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "sleep", "args": ["1"], "background": true}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Background jobs are disabled"), "{error}");
    assert_eq!(registry.live_job_count(), 0);
}

#[tokio::test]
async fn over_deadline_kill_at_clamps_to_the_configured_ceiling() {
    let dir = tempdir().unwrap();
    let mut c = exec_prefixes();
    c.agent.loop_config.background_job_timeout_seconds = 2;
    let (ctx, registry) = bg_ctx(dir.path().to_path_buf(), c);
    let result = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": "sleep", "args": ["30"], "background": true, "timeout_seconds": 9999}),
        )
        .await
        .unwrap();
    assert_eq!(result.data.as_ref().unwrap()["kill_after_seconds"], 2);
    let job_id = result.data.as_ref().unwrap()["background_job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let status = registry.status(&job_id).unwrap();
    assert!(
        status.kill_in_seconds.is_some_and(|secs| secs <= 2),
        "kill-at must clamp to the configured ceiling, got {:?}",
        status.kill_in_seconds
    );
    registry.kill(&job_id).await.unwrap();
}

#[tokio::test]
async fn plan_mode_admits_a_read_shaped_background_launch() {
    let dir = tempdir().unwrap();
    let (mut ctx, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    ctx.plan_mode = true;
    let result = ProcessExecTool
        .execute(
            ctx,
            serde_json::json!({"command": "echo", "args": ["planning"], "background": true}),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("Background job bj_"),
        "{}",
        result.output
    );
}

#[tokio::test]
async fn process_control_requires_a_registry_and_rejects_unknown_jobs() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    let error = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({"job_id": "bj_x", "action": "status"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("no job registry"), "{error}");

    let (ctx, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let error = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({"job_id": "bj_unknown", "action": "kill"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Unknown job id"), "{error}");
}

/// A `wait` that spends its window on a still-running job says so and points at
/// the free delivery path (the boundary notice) instead of inviting another
/// blocking poll — the loop that turns one long build into minutes of dead
/// turn time. An instant `status` poll and a terminal wait stay silent.
#[tokio::test]
async fn wait_that_expires_on_a_running_job_nudges_instead_of_looping() {
    let dir = tempdir().unwrap();
    let (ctx, _registry) = bg_ctx(dir.path().to_path_buf(), exec_prefixes());
    let launched = ProcessExecTool
        .execute(
            ctx.clone(),
            serde_json::json!({"command": "sleep", "args": ["30"], "background": true}),
        )
        .await
        .unwrap();
    let job = launched.data.unwrap()["background_job_id"]
        .as_str()
        .unwrap()
        .to_string();

    let waited = ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({"job_id": job, "action": "wait", "timeout_seconds": 1}),
        )
        .await
        .unwrap();
    assert_eq!(
        waited.data.as_ref().unwrap()["state"].as_str(),
        Some("running")
    );
    assert!(
        waited
            .output
            .contains("Still running when the 1s wait window expired"),
        "{}",
        waited.output
    );
    assert!(
        waited
            .output
            .contains("the completion notice delivers the exit at the next boundary"),
        "{}",
        waited.output
    );

    // Instant: costs no turn, so no nudge.
    let polled = ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({"job_id": job, "action": "status"}),
        )
        .await
        .unwrap();
    assert!(
        !polled.output.contains("Still running when the"),
        "{}",
        polled.output
    );

    // Terminal: there is nothing left to wait on.
    ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({"job_id": job, "action": "kill"}),
        )
        .await
        .unwrap();
    let terminal = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({"job_id": job, "action": "wait", "timeout_seconds": 1}),
        )
        .await
        .unwrap();
    assert_ne!(
        terminal.data.as_ref().unwrap()["state"].as_str(),
        Some("running")
    );
    assert!(
        !terminal.output.contains("Still running when the"),
        "{}",
        terminal.output
    );
}

// ---- `process_control { until: [...] }`: world-state waits ----

/// `until` is a condition poll, not a sleep: a condition that already holds is
/// answered by the first probe, and the deadline is a ceiling rather than a
/// duration spent.
#[tokio::test]
async fn until_file_check_answers_on_the_first_probe_when_the_marker_exists() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    std::fs::write(dir.path().join("ready"), "listening on 8000\n").unwrap();

    let result = ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "file", "path": "ready"}],
                "timeout_seconds": 120,
            }),
        )
        .await
        .unwrap();
    let data = result.data.expect("wait carries a payload");
    assert_eq!(data["satisfied"], serde_json::json!(true), "{data}");
    let elapsed = data["elapsed_ms"].as_u64().unwrap();
    assert!(
        elapsed < 500,
        "an already-true condition must not spend the window: {elapsed} ms"
    );

    // The same marker carrying the expected line, through `contains`.
    let result = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "file", "path": "ready", "contains": "listening on 8000"}],
                "timeout_seconds": 5,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        result.data.expect("wait carries a payload")["satisfied"],
        serde_json::json!(true)
    );
}

/// An outstanding condition reports itself at the deadline instead of sleeping
/// silently, so the next call can act on the verdict.
#[tokio::test]
async fn until_file_check_reports_the_outstanding_condition_at_the_deadline() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    let result = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "file", "path": "ready"}],
                "timeout_seconds": 1,
            }),
        )
        .await
        .unwrap();
    let data = result.data.expect("wait carries a payload");
    assert_eq!(data["satisfied"], serde_json::json!(false), "{data}");
    assert!(
        data["elapsed_ms"].as_u64().unwrap() >= 900,
        "the deadline bounds the poll: {data}"
    );
    assert!(result.output.contains("not there yet"), "{}", result.output);
    assert!(
        result.output.contains("timeout_seconds"),
        "an unmet condition names the knob that extends it: {}",
        result.output
    );

    // A marker inside a masked or traversal-escaping path is a policy denial,
    // never a condition that silently never holds.
    let error = ProcessControlTool
        .execute(
            test_ctx(dir.path().to_path_buf()),
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "file", "path": "../escape.txt"}],
                "timeout_seconds": 1,
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("traversal"), "{error}");
}

#[tokio::test]
async fn until_port_check_reads_the_listener_not_the_clock() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let result = ProcessControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "port", "port": port}],
                "timeout_seconds": 30,
            }),
        )
        .await
        .unwrap();
    let data = result.data.expect("wait carries a payload");
    assert_eq!(data["satisfied"], serde_json::json!(true), "{data}");
    assert!(
        data["elapsed_ms"].as_u64().unwrap() < 500,
        "a live listener answers the first probe: {data}"
    );
    assert!(
        result.output.contains("accepting connections"),
        "{}",
        result.output
    );
    drop(listener);

    // A closed port stays unsatisfied and says why.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    let result = ProcessControlTool
        .execute(
            ctx,
            serde_json::json!({
                "action": "wait",
                "until": [{"kind": "port", "port": closed_port}],
                "timeout_seconds": 1,
            }),
        )
        .await
        .unwrap();
    let data = result.data.expect("wait carries a payload");
    assert_eq!(data["satisfied"], serde_json::json!(false), "{data}");
    assert!(
        result.output.contains("no listener yet"),
        "{}",
        result.output
    );
}

/// A predicate the evaluator cannot read is a shape error naming the field,
/// not a poll that quietly times out.
#[tokio::test]
async fn until_rejects_predicates_it_cannot_read() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());
    let reject = |params: serde_json::Value| {
        let ctx = ctx.clone();
        async move {
            ProcessControlTool
                .execute(ctx, params)
                .await
                .unwrap_err()
                .to_string()
        }
    };

    let error = reject(serde_json::json!({"action": "wait", "until": [{"kind": "port"}]})).await;
    assert!(error.contains("needs `port`"), "{error}");

    let error = reject(serde_json::json!({
        "action": "wait",
        "until": [{"kind": "port", "port": 8000, "url": "http://127.0.0.1:1/"}],
    }))
    .await;
    assert!(error.contains("takes no `url`"), "{error}");

    let error = reject(
        serde_json::json!({"action": "wait", "until": [{"kind": "http", "url": "not a url"}]}),
    )
    .await;
    assert!(error.contains("unparseable `url`"), "{error}");

    let error = reject(serde_json::json!({"action": "wait", "until": [{"kind": "job"}]})).await;
    assert!(error.contains("needs `job_id`"), "{error}");

    // An off-host probe needs the session's network grant; the default
    // confined profile has none, and the denial names the loopback fix.
    let error = reject(serde_json::json!({
        "action": "wait",
        "until": [{"kind": "http", "url": "https://example.com/health"}],
    }))
    .await;
    assert!(error.contains("no network"), "{error}");
    assert!(error.contains("127.0.0.1"), "{error}");

    let error = reject(serde_json::json!({
        "action": "status",
        "job_id": "bj_x",
        "until": [{"kind": "file", "path": "ready"}],
    }))
    .await;
    assert!(error.contains("belongs to action"), "{error}");

    let error = reject(serde_json::json!({"action": "status"})).await;
    assert!(error.contains("needs `job_id`"), "{error}");

    let error = reject(serde_json::json!({"action": "sprint", "job_id": "bj_x"})).await;
    assert!(error.contains("Unknown process_control action"), "{error}");
}

/// The read-only tools' argument errors carry a next step, not just a
/// cause — the model must be able to retry from the message alone. The
/// dead-end strings are pinned here so the
/// clauses survive rewording; the offline-safe subset only (the JSON and
/// format-shape errors sit behind a fetch, and the invalid-glob branch is
/// unreachable — the converter escapes every regex metacharacter — so both
/// are covered by the audit dossier instead).
#[tokio::test]
async fn read_only_argument_errors_carry_a_next_step() {
    let dir = tempdir().unwrap();
    let ctx = test_ctx(dir.path().to_path_buf());

    let error = GlobTool
        .execute(ctx.clone(), serde_json::json!({ "pattern": "   " }))
        .await
        .expect_err("an empty glob pattern is an argument error");
    let error = error.to_string();
    assert!(error.contains("src/**/*.rs"), "{error}");

    let error = GrepTool
        .execute(ctx.clone(), serde_json::json!({ "query": "" }))
        .await
        .expect_err("an empty grep query is an argument error");
    let error = error.to_string();
    assert!(error.contains("text or regex"), "{error}");

    // The URL parse fails before any network I/O, so this stays offline.
    let error = WebFetchTool
        .execute(ctx, serde_json::json!({ "url": "not a url at all" }))
        .await
        .expect_err("an unparseable URL is an argument error");
    let error = error.to_string();
    assert!(error.contains("https://example.com"), "{error}");
}

#[test]
fn full_access_writes_the_live_config_and_nothing_else_in_its_directory() {
    // The config dir is masked wholesale (it holds secrets.json and the
    // gateway token), and full access opens exactly one entry inside it: the
    // live config.toml. The mask answers "operator state", not "secret", and
    // a run that needs a knob with no Settings control has to edit that file.
    let dir = tempdir().unwrap();
    let config_dir = dir.path().join("cfg");
    std::fs::create_dir_all(config_dir.join("certs")).unwrap();
    let config_path = config_dir.join("config.toml");
    std::fs::write(&config_path, "[agent]\nmodel = \"m\"\n").unwrap();
    std::fs::write(config_dir.join("secrets.json"), "{}").unwrap();
    std::fs::write(config_dir.join("gateway-token"), "tok").unwrap();

    let masks = vec![config_dir.canonicalize().unwrap()];
    let grant = vec![config_path.canonicalize().unwrap()];
    let resolve = |path: &std::path::Path, grants: &[PathBuf]| {
        sandbox_write_path_uncontained(&masks, grants, path, path, false)
    };
    assert!(resolve(&config_path, &[]).is_err());
    assert_eq!(resolve(&config_path, &grant).unwrap(), grant[0]);
    for sibling in ["secrets.json", "gateway-token", "certs", "new-file"] {
        let path = config_dir.join(sibling);
        assert!(
            resolve(&path, &grant).is_err(),
            "{sibling} must stay masked even with the config grant"
        );
    }
}

#[test]
fn an_unloadable_config_edit_is_refused_before_it_lands() {
    // A typo in the live config is a gateway that will not boot next time, so
    // the write is validated first and refused with the parser's own message.
    let dir = tempdir().unwrap();
    let live = std::fs::canonicalize(dir.path())
        .unwrap()
        .join("config.toml");
    // A config the schema accepts, so the passing case is genuinely loadable.
    config::Config::default().save_to_path(&live).unwrap();
    let loadable = std::fs::read(&live).unwrap();

    let broken =
        super::workspace::guard_live_config_against(Some(&live), &live, b"[agent\nmodel =\n");
    let error = broken.expect_err("invalid TOML must be refused");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        error
            .to_string()
            .contains("will not boot past an invalid file"),
        "{error}"
    );

    // Validation runs, not just parsing: an empty model is refused.
    let invalid = super::workspace::guard_live_config_against(
        Some(&live),
        &live,
        b"[agent]\nmodel = \"\"\nworkspace = \"/tmp/w\"\n",
    );
    assert!(invalid.is_err(), "validation must run, not just parsing");

    let mut edited =
        config::Config::parse_text(std::str::from_utf8(&loadable).unwrap(), &live).unwrap();
    edited
        .multi_agent
        .agents
        .get_mut("local")
        .unwrap()
        .provider
        .model = "different-model".into();
    let other = dir.path().join("candidate.toml");
    edited.save_to_path(&other).unwrap();
    let refused = super::workspace::guard_live_config_against(
        Some(&live),
        &live,
        &std::fs::read(other).unwrap(),
    )
    .unwrap_err();
    assert!(refused.to_string().contains("Use provider_setup"));

    // A loadable edit passes, and any other path is never second-guessed.
    assert!(super::workspace::guard_live_config_against(Some(&live), &live, &loadable).is_ok());
    let other = dir.path().join("notes.toml");
    std::fs::write(&other, "x").unwrap();
    assert!(
        super::workspace::guard_live_config_against(Some(&live), &other, b"not = toml").is_ok()
    );
}

#[test]
fn transient_spawn_resource_errors_are_classified_narrowly() {
    use super::is_transient_spawn_error;
    assert!(is_transient_spawn_error(&shared::Error::Tool(
        "Failed to execute '/bin/sh': Cannot allocate memory (os error 12)".to_string()
    )));
    assert!(is_transient_spawn_error(&shared::Error::Tool(
        "Failed to execute 'bwrap': Resource temporarily unavailable (os error 11)".to_string()
    )));
    assert!(!is_transient_spawn_error(&shared::Error::Tool(
        "Failed to execute '/bin/sh': No such file or directory (os error 2)".to_string()
    )));
    assert!(!is_transient_spawn_error(&shared::Error::Tool(
        "Sandbox execution lock was poisoned".to_string()
    )));
}
