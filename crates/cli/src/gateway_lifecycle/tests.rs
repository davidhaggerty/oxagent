use super::*;
use crate::test_support::writable_tempdir;
use std::fs;

#[test]
fn test_pid_file_write_read_remove() {
    let dir = writable_tempdir();
    let config_dir = dir.path();

    // Initially no pid file
    assert!(read_pid_file(config_dir).is_none());

    // Write — the production path writes the pid inline (see
    // `start_managed_gateway`); mirror that here so the test still covers
    // the read-after-write round trip.
    std::fs::write(pid_file_path(config_dir), format!("{}", std::process::id())).unwrap();
    let pid = read_pid_file(config_dir);
    assert!(pid.is_some(), "pid file should be readable after write");
    assert_eq!(pid.unwrap(), std::process::id());

    // Remove
    remove_pid_file(config_dir);
    assert!(read_pid_file(config_dir).is_none());
}

#[test]
fn test_read_pid_file_stale_content() {
    let dir = writable_tempdir();
    let config_dir = dir.path();
    let path = pid_file_path(config_dir);

    // Write a realistic but stale PID that is unlikely to be running
    // on a dev machine (99999 is well above typical macOS ephemeral range).
    fs::write(&path, "99999").unwrap();
    let pid = read_pid_file(config_dir);
    assert_eq!(pid, Some(99999));

    // The PID should not be running (we just made it up).
    assert!(!is_pid_running(99999));
}

#[test]
fn test_pid_file_with_invalid_content() {
    let dir = writable_tempdir();
    let config_dir = dir.path();
    let path = pid_file_path(config_dir);

    // Non-numeric content should not parse as a PID.
    fs::write(&path, "not-a-number").unwrap();
    assert!(read_pid_file(config_dir).is_none());
}

#[cfg(unix)]
#[test]
fn test_pid_is_oxagent_false_for_foreign_process() {
    // A running process that is not oxmark (the test spawns `sleep`) must
    // never be identified as the gateway — the recycled-PID guard.
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(
        !pid_is_oxagent(pid),
        "foreign process must not pass the check"
    );
    // The contract is asserted; reap the child instead of waiting out its
    // full sleep (a 30 s `wait` made this one of the slowest tests in the
    // suite for no extra coverage).
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
#[test]
fn test_pid_is_oxagent_false_for_dead_pid() {
    // A dead PID (kill -0 fails) is not a gateway either.
    assert!(!pid_is_oxagent(99999));
}

// Windows twin of the Unix foreign/dead-pid identity tests: `ping -n` is the
// canonical multi-second sleep stub on Windows (no `sleep` binary there).
#[cfg(windows)]
fn spawn_foreign_process() -> std::process::Child {
    std::process::Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[cfg(windows)]
#[test]
fn test_pid_is_oxagent_false_for_foreign_process() {
    // A running process that is not oxmark (PING.EXE) must never be
    // identified as the gateway — the recycled-PID guard via tasklist.
    let mut child = spawn_foreign_process();
    let pid = child.id();
    assert!(
        !pid_is_oxagent(pid),
        "foreign process must not pass the check"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn test_pid_is_oxagent_false_for_dead_pid() {
    // A PID tasklist does not recognize is not a gateway either.
    assert!(!pid_is_oxagent(99999));
}

#[cfg(windows)]
#[test]
fn test_is_pid_running_false_for_dead_pid() {
    // `tasklist` exits 0 and prints an `INFO: No tasks…` banner on stdout when
    // the PID is absent; that banner must not read as a live process.
    assert!(!is_pid_running(999_999));
}

#[cfg(unix)]
#[test]
fn test_stop_refuses_to_kill_foreign_pid() {
    // A pid file pointing at a recycled foreign PID: stop must clear the
    // stale file WITHOUT signaling the foreign process.
    let dir = writable_tempdir();
    let config_dir = dir.path();
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    fs::write(pid_file_path(config_dir), pid.to_string()).unwrap();

    let stopped = stop_managed_gateway(config_dir).unwrap();
    assert!(!stopped, "no managed gateway was running");

    // The foreign process must be untouched.
    let alive = std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        alive,
        "foreign process was killed — stop must verify identity"
    );
    assert!(
        read_pid_file(config_dir).is_none(),
        "stale pid file should be cleared"
    );
    // Contract asserted; reap the spawned child rather than waiting out
    // its full sleep.
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn test_stop_refuses_to_kill_foreign_pid() {
    // A pid file pointing at a recycled foreign PID (PING.EXE): stop must
    // clear the stale file WITHOUT terminating the foreign process.
    let dir = writable_tempdir();
    let config_dir = dir.path();
    let mut child = spawn_foreign_process();
    let pid = child.id();
    fs::write(pid_file_path(config_dir), pid.to_string()).unwrap();

    let stopped = stop_managed_gateway(config_dir).unwrap();
    assert!(!stopped, "no managed gateway was running");

    // The foreign process must be untouched.
    let alive = is_pid_running(pid);
    assert!(
        alive,
        "foreign process was killed — stop must verify identity"
    );
    assert!(
        read_pid_file(config_dir).is_none(),
        "stale pid file should be cleared"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn test_stop_clears_dead_pid_file() {
    // A pid file with a dead PID is cleared by stop, but nothing was
    // stopped — the caller must not print "Gateway stopped." (`status`
    // tells the user to run stop to clear a stale file; the reply
    // "No managed gateway was running." is the honest match).
    let dir = writable_tempdir();
    let config_dir = dir.path();
    fs::write(pid_file_path(config_dir), "99999").unwrap();

    let stopped = stop_managed_gateway(config_dir).unwrap();
    assert!(
        !stopped,
        "dead pid file clears but reports no gateway stopped"
    );
    assert!(read_pid_file(config_dir).is_none());
}

#[test]
fn test_gateway_stderr_tail_takes_the_error_line() {
    // The child's stderr mixes tracing lines and the banner with the
    // final error; the tail must be the last non-empty line (the error).
    let dir = writable_tempdir();
    let path = dir.path().join("stderr.log");
    fs::write(
        &path,
        "INFO oxmark: Starting gateway...\nResolved model automatically\n\
         Error: Gateway error: IO error: address 127.0.0.1:18789 is already in use\n",
    )
    .unwrap();

    let tail = gateway_stderr_tail(&path);
    assert!(tail.contains("is already in use"), "tail: {tail}");

    // Missing file / empty content yields no suffix.
    assert_eq!(gateway_stderr_tail(&dir.path().join("nope.log")), "");
    fs::write(&path, "  \n").unwrap();
    assert_eq!(gateway_stderr_tail(&path), "");
}

#[test]
fn test_is_gateway_health_body_accepts_the_real_health_json() {
    assert!(is_gateway_health_body(
        r#"{"status":"ok","timestamp":"2026-08-10T00:00:00Z"}"#
    ));
    // Whitespace and field order don't matter.
    assert!(is_gateway_health_body(
        "{ \"timestamp\":\"x\",\n \"status\": \"ok\" }"
    ));
}

#[test]
fn test_is_gateway_health_body_rejects_foreign_responders() {
    // The gateway-down scenario: a foreign HTTP server on the port.
    assert!(!is_gateway_health_body(
        "<!DOCTYPE html><html>Directory listing</html>"
    ));
    assert!(!is_gateway_health_body("not json at all"));
    // A gateway-shaped JSON object with a different status is not ours.
    assert!(!is_gateway_health_body(r#"{"status":"degraded"}"#));
    // The empty body a bare 200 carries.
    assert!(!is_gateway_health_body(""));
    // Valid JSON that isn't an object.
    assert!(!is_gateway_health_body(r#"[1,2,3]"#));
}

#[test]
fn test_pid_file_empty_content() {
    let dir = writable_tempdir();
    let path = pid_file_path(dir.path());
    fs::write(&path, "").unwrap();
    assert!(read_pid_file(dir.path()).is_none());
}
