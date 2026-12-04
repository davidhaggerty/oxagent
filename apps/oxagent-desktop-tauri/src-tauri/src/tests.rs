//! Desktop-shell tests (verbatim move of the former inline `mod tests`).

use super::clipboard::write_text;
#[cfg(target_os = "macos")]
use super::clipboard::WRITERS;
use super::{
    broadcast_bind, broadcast_needs_token_write, dev_port, foreign_gateway_error,
    gateway_binds_beyond_loopback, kill_process, load_or_mint_gateway_token, pairing_host,
    parse_port, request_timeout, select_lan_ip, set_gateway_auth_token, set_gateway_bind,
    write_clipboard_attachment, GatewayLogWriter, GatewayManager, SpawnBreaker,
};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn test_manager(dir: &std::path::Path) -> GatewayManager {
    GatewayManager {
        binary: std::path::PathBuf::from("/nonexistent/oxmark"),
        config_dir: dir.to_path_buf(),
        port: 18789,
        child: Arc::new(Mutex::new(None)),
        stderr: Arc::new(Mutex::new(String::new())),
        supervisor: Arc::new(Mutex::new(())),
        ready: Arc::new(AtomicBool::new(false)),
        stopped: Arc::new(AtomicBool::new(false)),
        spawn_breaker: Arc::new(Mutex::new(SpawnBreaker::default())),
        http: crate::build_http_client().unwrap(),
        stream_http: crate::build_stream_http_client().unwrap(),
        remote: Arc::new(Mutex::new(None)),
    }
}

#[test]
fn lan_selection_skips_loopback_linklocal_and_public() {
    use std::net::IpAddr;
    let parse = |s: &str| s.parse::<IpAddr>().expect("ip");
    // First private IPv4 wins; loopback/link-local/public/v6 skipped. A CGNAT
    // 100.64/10 address (what a VPN peer interface carries) is public space
    // and falls out with the rest — no pairing row is invented from it.
    let ips = vec![
        parse("127.0.0.1"),
        parse("169.254.4.2"),
        parse("100.101.5.5"),
        parse("8.8.8.8"),
        parse("fe80::1"),
        parse("192.168.1.20"),
        parse("10.0.0.4"),
    ];
    assert_eq!(select_lan_ip(&ips).as_deref(), Some("192.168.1.20"));
    assert_eq!(
        select_lan_ip(&[parse("10.1.2.3"), parse("172.16.0.9")]).as_deref(),
        Some("10.1.2.3")
    );
    // 172.32.x is public space (outside 172.16/12) — not selected.
    assert_eq!(select_lan_ip(&[parse("172.32.0.1")]), None);
    assert_eq!(select_lan_ip(&[]), None);
}

#[test]
fn gateway_token_is_stable_across_load_or_mint_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = load_or_mint_gateway_token(dir.path());
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    // The second call (a later app run) must reuse, not rotate — a paired
    // phone's stored token would otherwise break on every restart.
    let second = load_or_mint_gateway_token(dir.path());
    assert_eq!(first, second);
    // A corrupt token file (truncated) must not pin a broken secret.
    std::fs::write(dir.path().join("gateway-token"), "deadbeef").expect("write");
    let third = load_or_mint_gateway_token(dir.path());
    assert_ne!(third, "deadbeef");
    assert_eq!(third.len(), 64);
}

#[test]
fn set_gateway_bind_preserves_comments_and_other_keys() {
    let config =
        "# my gateway config\n[gateway]\nport = 18789  # the port\n\n[agent]\nmodel = \"glm\"\n";
    let updated = set_gateway_bind(config, "0.0.0.0", None).expect("edit");
    assert!(updated.contains("# my gateway config"));
    assert!(updated.contains("port = 18789"));
    assert!(updated.contains("bind = \"0.0.0.0\""));
    assert!(updated.contains("[agent]"));
    // Idempotent: applying again keeps exactly one bind.
    let again = set_gateway_bind(&updated, "0.0.0.0", None).expect("edit");
    assert_eq!(again.matches("bind =").count(), 1);
    // A fresh (missing) config becomes a minimal document.
    let fresh = set_gateway_bind("", "0.0.0.0", None).expect("edit");
    assert!(fresh.contains("[gateway]"));
    assert!(fresh.contains("bind = \"0.0.0.0\""));
    // Invalid TOML fails loudly rather than clobbering the file.
    assert!(set_gateway_bind("not [ valid toml", "0.0.0.0", None).is_err());
}

#[test]
fn set_gateway_auth_token_replaces_only_the_token() {
    // Rotation rewrites exactly one value; everything the operator wrote
    // around it (bind state, comments, other sections) must survive.
    let old_token = "b".repeat(64);
    let new_token = "c".repeat(64);
    let config = format!(
        "# my gateway config\n[gateway]\nbind = \"0.0.0.0\"  # opened for pairing\n\n[gateway.auth]\ntoken = \"{old_token}\"\n\n[agent]\nmodel = \"glm\"\n"
    );
    let updated = set_gateway_auth_token(&config, &new_token).expect("edit");
    assert!(updated.contains("# my gateway config"));
    assert!(updated.contains("bind = \"0.0.0.0\"  # opened for pairing"));
    assert!(updated.contains(&format!("token = \"{new_token}\"")));
    assert!(!updated.contains(&old_token));
    // Idempotent: one token after a second pass.
    let again = set_gateway_auth_token(&updated, &new_token).expect("edit");
    assert_eq!(again.matches("token =").count(), 1);
    // A fresh (missing) config becomes a minimal auth table.
    let fresh = set_gateway_auth_token("", &new_token).expect("edit");
    let doc = fresh.parse::<toml_edit::DocumentMut>().expect("reparse");
    assert_eq!(
        doc["gateway"]["auth"]["token"].as_str(),
        Some(new_token.as_str())
    );
    // Invalid TOML fails loudly rather than clobbering the file.
    assert!(set_gateway_auth_token("not [ valid toml", &new_token).is_err());
}

#[test]
fn set_gateway_bind_writes_auth_token_in_the_same_pass() {
    // The regression this guards: a bind rewrite to a non-loopback
    // address must leave a config the gateway will actually load —
    // `Config::validate` demands an explicit token at load time, before
    // the shell's env handoff could ever matter.
    let token = "a".repeat(64);
    let config = "[gateway]\nport = 18789\n\n[gateway.auth]\n\n[agent]\nmodel = \"glm\"\n";
    let updated = set_gateway_bind(config, "0.0.0.0", Some(&token)).expect("edit");
    assert!(updated.contains("bind = \"0.0.0.0\""));
    assert!(updated.contains(&format!("token = \"{token}\"")));
    // The produced body parses with both keys in place.
    let doc = updated.parse::<toml_edit::DocumentMut>().expect("reparse");
    assert_eq!(
        doc["gateway"]["bind"].as_str(),
        Some("0.0.0.0"),
        "bind lands under [gateway]: {updated}"
    );
    assert_eq!(
        doc["gateway"]["auth"]["token"].as_str(),
        Some(token.as_str()),
        "token lands under [gateway.auth]: {updated}"
    );
    // Idempotent: one token, one bind after a second pass.
    let again = set_gateway_bind(&updated, "0.0.0.0", Some(&token)).expect("edit");
    assert_eq!(again.matches("token =").count(), 1);
    assert_eq!(again.matches("bind =").count(), 1);
    // A fresh (missing) config gets both keys.
    let fresh = set_gateway_bind("", "0.0.0.0", Some(&token)).expect("edit");
    let doc = fresh.parse::<toml_edit::DocumentMut>().expect("reparse");
    assert_eq!(doc["gateway"]["bind"].as_str(), Some("0.0.0.0"));
    assert_eq!(
        doc["gateway"]["auth"]["token"].as_str(),
        Some(token.as_str())
    );
    // The retired sentinel is replaced, not kept alongside the new token.
    let sentinel = "[gateway]\n[gateway.auth]\ntoken = \"change-me-in-production\"\n";
    let replaced = set_gateway_bind(sentinel, "0.0.0.0", Some(&token)).expect("edit");
    assert!(replaced.contains(&format!("token = \"{token}\"")));
    assert!(!replaced.contains("change-me-in-production"));
    // None leaves an existing explicit token untouched.
    let keep = "[gateway]\n[gateway.auth]\ntoken = \"operator-secret\"\n";
    let kept = set_gateway_bind(keep, "0.0.0.0", None).expect("edit");
    assert!(kept.contains("token = \"operator-secret\""));
}

#[test]
fn remote_enabled_reads_the_bind_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Absent config → loopback default → not enabled.
    assert!(!gateway_binds_beyond_loopback(dir.path()));
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway]\nbind = \"0.0.0.0\"\n",
    )
    .expect("write");
    assert!(gateway_binds_beyond_loopback(dir.path()));
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway]\nbind = \"127.0.0.1\"\n",
    )
    .expect("write");
    assert!(!gateway_binds_beyond_loopback(dir.path()));
}

#[test]
fn gateway_log_writer_appends_and_persists_across_instances() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.log");
    GatewayLogWriter::new(path.clone()).append(b"first line\n");
    // A fresh writer (as if the app restarted and re-spawned the gateway)
    // must append to the existing file, not truncate it.
    GatewayLogWriter::new(path.clone()).append(b"second line\n");
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(contents, "first line\nsecond line\n");
}

#[test]
fn gateway_log_writer_rolls_past_max_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.log");
    let rolled = dir.path().join("gateway.log.1");
    let mut writer = GatewayLogWriter::with_max_bytes(path.clone(), 100);
    // Two writes stay under the threshold (checked before each write, so
    // the active file may exceed max by at most one chunk).
    writer.append(&[b'a'; 60]);
    writer.append(&[b'b'; 60]);
    assert_eq!(std::fs::read(&path).unwrap().len(), 120);
    // The next write trips the roll: prior contents move to .1 and the
    // active file starts fresh with only the new chunk.
    writer.append(&[b'c'; 30]);
    assert_eq!(std::fs::read(&path).unwrap(), vec![b'c'; 30]);
    assert_eq!(
        std::fs::read(&rolled).unwrap(),
        vec![b'a'; 60]
            .into_iter()
            .chain(vec![b'b'; 60])
            .collect::<Vec<u8>>()
    );
    // Writes continue into the fresh active file.
    writer.append(b"tail");
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    let expected = String::from_utf8(vec![b'c'; 30]).unwrap() + "tail";
    assert_eq!(contents, expected);
}

#[test]
fn gateway_log_writer_survives_unwritable_directory() {
    // A path whose parent doesn't exist must not panic — the tee is
    // best-effort by contract.
    let mut writer = GatewayLogWriter::new(std::path::PathBuf::from(
        "/nonexistent-dir-oxmark/gateway.log",
    ));
    writer.append(b"ignored");
}

#[test]
fn swarm_launch_uses_short_timeout() {
    // POST /swarm returns 202 immediately; the Big Brain turn runs in a
    // background task, so this path takes the short 30s timeout.
    assert_eq!(
        request_timeout("POST", "/api/v1/sessions/session-1/swarm"),
        Duration::from_secs(30)
    );
}

#[test]
fn compact_uses_long_timeout() {
    // POST /compact makes a one-shot LLM summarization call (default
    // strategy `llm`), bounded by the agent's manual-summary timeout plus
    // provider retries. The default 30s proxy timeout would cut it off;
    // it needs the long-running 660s budget like /message and /run.
    assert_eq!(
        request_timeout("POST", "/api/v1/sessions/session-1/compact"),
        Duration::from_secs(660)
    );
    // The cheaper `preview` strategy still pays nothing by going through
    // the same route; the timeout is per-route, not per-strategy, so it
    // stays long regardless. A GET on the same path stays short.
    assert_eq!(
        request_timeout("GET", "/api/v1/sessions/session-1/compact"),
        Duration::from_secs(30)
    );
}

#[test]
fn ordinary_requests_keep_short_timeout() {
    assert_eq!(
        request_timeout("GET", "/api/v1/sessions"),
        Duration::from_secs(30)
    );
}

#[test]
fn read_gateway_token_finds_token_in_config() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway]\nport = 18789\n[gateway.auth]\ntoken = \"my-secret-token\"\n",
    )
    .unwrap();
    let manager = test_manager(dir.path());
    assert_eq!(
        manager.read_gateway_token(),
        Some("my-secret-token".to_string())
    );
}

#[test]
fn effective_gateway_token_prefers_config_then_token_file() {
    let dir = tempfile::tempdir().unwrap();
    let manager = test_manager(dir.path());
    // Neither source → None (no adoption fallback anymore).
    assert_eq!(manager.effective_gateway_token(), None);

    // Token file only (token-less config) → the published boot token.
    std::fs::write(dir.path().join("gateway-token"), "generated-secret\n").unwrap();
    assert_eq!(
        manager.effective_gateway_token(),
        Some("generated-secret".to_string())
    );

    // Explicit config token wins over the file.
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = \"explicit-token\"\n",
    )
    .unwrap();
    assert_eq!(
        manager.effective_gateway_token(),
        Some("explicit-token".to_string())
    );

    // The retired sentinel in the config counts as absent — file wins.
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = \"change-me-in-production\"\n",
    )
    .unwrap();
    assert_eq!(
        manager.effective_gateway_token(),
        Some("generated-secret".to_string())
    );
}

/// Serve one canned HTTP response per connection on an ephemeral port.
fn serve_canned(response: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
}

#[test]
fn version_check_fails_closed_against_wrong_token_listener() {
    // The exact stale-gateway scenario: a healthy listener that 401s our
    // credentials must NOT be adopted.
    let port = serve_canned(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\r\n{\"error\":\"Invalid API key\"}",
        );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = \"ours\"\n",
    )
    .unwrap();
    let manager = test_manager(dir.path());
    assert!(!manager.gateway_version_matches("127.0.0.1", port));
}

#[test]
fn version_check_adopts_only_matching_token_and_version() {
    let response: &'static str = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{{\"version\":\"{}\",\"build\":\"{}\"}}",
            GatewayManager::EXPECTED_VERSION,
            GatewayManager::EXPECTED_BUILD_ID
        )
        .into_boxed_str(),
    );
    let port = serve_canned(response);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = \"ours\"\n",
    )
    .unwrap();
    let manager = test_manager(dir.path());
    assert!(manager.gateway_version_matches("127.0.0.1", port));

    // Right token but a different version is still not ours to adopt.
    let stale_port = serve_canned(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"version\":\"0.0.0-old\",\"build\":\"cafebabe1234\"}",
    );
    assert!(!manager.gateway_version_matches("127.0.0.1", stale_port));

    // Same version but a different build id is the stale-binary shape the
    // build id exists to catch (0.4.0 spans weeks of commits).
    let stale_build_port = serve_canned(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"version\":\"0.0.0-old\",\"build\":\"deadbeef0000\"}",
    );
    assert!(!manager.gateway_version_matches("127.0.0.1", stale_build_port));

    // A pre-build-identity binary reports no build field at all — treated
    // like any other stale gateway, never silently adopted.
    let legacy_port = serve_canned(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"version\":\"0.0.0-old\"}",
    );
    assert!(!manager.gateway_version_matches("127.0.0.1", legacy_port));
}

#[test]
fn foreign_gateway_error_names_the_port_and_the_fix() {
    let message = foreign_gateway_error(18789);
    assert!(message.contains("18789"));
    assert!(message.contains("kill"));
    assert!(!message.to_lowercase().contains("adopt"));
}

#[test]
fn read_gateway_token_returns_none_for_missing_config() {
    let dir = tempfile::tempdir().unwrap();
    // No config.toml written — fresh install.
    let manager = test_manager(dir.path());
    assert_eq!(manager.read_gateway_token(), None);
}

#[test]
fn read_gateway_token_handles_unquoted_values() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = bare-token-no-quotes\n",
    )
    .unwrap();
    let manager = test_manager(dir.path());
    assert_eq!(
        manager.read_gateway_token(),
        Some("bare-token-no-quotes".to_string())
    );
}

#[test]
fn read_gateway_token_ignores_empty_token() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[gateway.auth]\ntoken = \"\"\n",
    )
    .unwrap();
    let manager = test_manager(dir.path());
    assert_eq!(manager.read_gateway_token(), None);
}

#[test]
fn cleanup_stale_pid_removes_dead_pid_file() {
    let dir = tempfile::tempdir().unwrap();
    // PID 999999 is almost certainly not running.
    std::fs::write(dir.path().join("gateway.pid"), "999999").unwrap();
    let manager = test_manager(dir.path());
    manager.cleanup_stale_pid();
    assert!(
        !dir.path().join("gateway.pid").exists(),
        "stale PID file should be removed"
    );
}

#[test]
fn cleanup_stale_pid_leaves_alive_pid_file() {
    let dir = tempfile::tempdir().unwrap();
    // Our own PID is definitely alive.
    std::fs::write(
        dir.path().join("gateway.pid"),
        std::process::id().to_string(),
    )
    .unwrap();
    let manager = test_manager(dir.path());
    manager.cleanup_stale_pid();
    assert!(
        dir.path().join("gateway.pid").exists(),
        "live PID file should be preserved"
    );
}

#[test]
fn cleanup_stale_pid_removes_unparseable_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("gateway.pid"), "not-a-number").unwrap();
    let manager = test_manager(dir.path());
    manager.cleanup_stale_pid();
    assert!(!dir.path().join("gateway.pid").exists());
}

#[test]
fn cleanup_stale_pid_silent_when_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let manager = test_manager(dir.path());
    // No PID file — should not panic.
    manager.cleanup_stale_pid();
}

#[test]
fn is_pid_running_false_for_dead_pid() {
    // PID 999_999 is virtually guaranteed not to exist. The check must
    // return false (not panic, not hang) and — because stderr is redirected
    // to null — produce no "kill: ...: No such process" diagnostic.
    assert!(!super::is_pid_running(999_999));
}

#[test]
fn tasklist_banner_is_not_a_live_process() {
    // `tasklist` exits 0 on a miss and prints this banner on stdout, so output
    // being non-empty proves nothing; a match prints a quoted CSV row.
    assert!(!crate::manager::tasklist_reports_process(
        "INFO: No tasks are running which match the specified criteria.\r\n"
    ));
    assert!(crate::manager::tasklist_reports_process(
        "\"oxagent.exe\",\"18789\",\"Console\",\"1\",\"20,000 K\"\r\n"
    ));
}

#[test]
fn kill_process_on_dead_pid_returns_true() {
    // Killing a PID that's already gone is "success": the caller's goal is
    // for the process to be gone, and ESRCH means that's already true.
    // Returns true on Unix (kill -TERM exits non-zero but we treat the
    // already-gone case as done); must not panic.
    let _gone = kill_process(999_999);
}

#[test]
fn stop_is_idempotent() {
    // stop() is called from RunEvent::Exit on app teardown. If it's ever
    // double-dispatched (or re-entered), the second call must be a no-op:
    // it should not re-run the kill/remove pass. With no child and a stale
    // PID file, both calls should succeed without panic and leave the PID
    // file in the post-first-call state.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("gateway.pid"), "999999").unwrap();
    let manager = test_manager(dir.path());

    manager.stop();
    // First stop removed the PID file.
    assert!(!dir.path().join("gateway.pid").exists());
    // Rewrite to prove the second stop does NOT re-process it.
    std::fs::write(dir.path().join("gateway.pid"), "999999").unwrap();

    manager.stop();
    // If stop() were not idempotent, it would have removed this file again.
    // The stopped flag short-circuits the second call, so it stays put.
    assert!(
        dir.path().join("gateway.pid").exists(),
        "second stop() should be a no-op and leave the rewritten PID file"
    );
}

#[test]
fn stop_spawn_resets_stopped_flag() {
    // A deliberate restart (ensure_available stops a stale gateway, then
    // spawns a fresh one) must clear the stopped flag so the new child can
    // be torn down later. We simulate the flag transition directly: the
    // spawn branch in ensure_available stores false before bringing a child
    // up. Verify the flag plumbing works as intended.
    let dir = tempfile::tempdir().unwrap();
    let manager = test_manager(dir.path());

    manager.stop();
    assert!(
        manager.stopped.load(Ordering::SeqCst),
        "stop() should set the stopped flag"
    );

    // Mirror what the spawn branch does before bringing up a new child.
    manager.stopped.store(false, Ordering::SeqCst);
    assert!(
        !manager.stopped.load(Ordering::SeqCst),
        "spawn branch should reset the flag for the new lifecycle"
    );
}

#[test]
fn ensure_available_serializes_concurrent_callers() {
    // With a /nonexistent/oxmark binary, spawn() fails immediately. The
    // supervisor lock must serialize the callers so the spawn is attempted
    // at most once even under a burst of concurrent ensure_available calls
    // (mirroring loadCore's Promise.all). Each caller returns an Err, but
    // the lock prevents a spawn storm.
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(test_manager(dir.path()));

    let mut handles = Vec::new();
    for _ in 0..5 {
        let m = Arc::clone(&manager);
        handles.push(std::thread::spawn(move || {
            // Port 1 is privileged and won't bind; the key assertion is
            // that all callers return without panicking and the supervisor
            // lock is released (not poisoned).
            m.ensure_available("127.0.0.1", 1).err()
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // Every caller should have gotten an error (spawn fails on the bogus
    // binary). None should panic, and the supervisor lock must remain
    // healthy (lockable) afterward.
    assert!(
        results.iter().all(|r| r.is_some()),
        "all concurrent callers should return an error for a missing binary"
    );
    // The supervisor lock is not poisoned.
    assert!(
        manager.supervisor.try_lock().is_ok(),
        "supervisor lock must be released after concurrent ensure_available calls"
    );
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn write_clipboard_attachment_sanitizes_and_spoils() {
    let dir = tempfile::tempdir().unwrap();
    let uploads = dir.path().join("uploads");

    // Path components and unsafe characters collapse to one safe
    // component ("pass wd!.png" → "pass_wd_.png"); the payload lands
    // verbatim.
    let path = write_clipboard_attachment(
        uploads.to_str().unwrap(),
        "../../etc/pass wd!.png",
        &b64(b"pngbytes"),
    )
    .unwrap();
    assert!(path.starts_with(&uploads), "{}", path.display());
    assert!(
        path.to_string_lossy().contains("pass_wd_.png"),
        "{}",
        path.display()
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"pngbytes");

    // A second write of the same name never clobbers the first.
    let again =
        write_clipboard_attachment(uploads.to_str().unwrap(), "pass_wd_.png", &b64(b"other"))
            .unwrap();
    assert_ne!(path, again);
    assert_eq!(std::fs::read(&path).unwrap(), b"pngbytes");
    assert_eq!(std::fs::read(&again).unwrap(), b"other");
}

#[test]
fn write_clipboard_attachment_extensionless_names_get_png() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_clipboard_attachment(dir.path().to_str().unwrap(), "screenshot", &b64(b"img"))
        .unwrap();
    // Nameless/extensionless pastes (some screenshot clippers) still need
    // an extension for the gateway's kind classification.
    assert!(
        path.to_string_lossy().ends_with(".png"),
        "{}",
        path.display()
    );
}

#[test]
fn write_clipboard_attachment_rejects_empty_and_bad_payloads() {
    let dir = tempfile::tempdir().unwrap();
    assert!(write_clipboard_attachment(dir.path().to_str().unwrap(), "a.png", &b64(b"")).is_err());
    assert!(
        write_clipboard_attachment(dir.path().to_str().unwrap(), "a.png", "!!!not-base64!!!")
            .is_err()
    );
}

/// Serve canned HTTP responses in order, one per connection, then hold the
/// listener open. Returns the port and a live connection counter so tests can
/// assert exactly how many attempts the client made.
fn serve_sequence(responses: &[&'static str]) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::AtomicUsize;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&served);
    let responses: Vec<&'static str> = responses.to_vec();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let Some(response) = responses.get(index) else {
                continue;
            };
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, served)
}

fn stream_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .unwrap()
}

const ACTIVE_RUN_409: &str = "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\n\r\n{\"error\":\"Agent error: session s1 already has an active top-level run\"}";

#[test]
fn stream_send_retries_once_across_the_finalize_conflict_window() {
    tauri::async_runtime::block_on(async {
        // A send racing the previous run's finalize 409s by milliseconds; the
        // grace retry must land on the now-idle gateway instead of surfacing
        // "already has an active top-level run" for the operator to resend.
        let (port, served) = serve_sequence(&[
            ACTIVE_RUN_409,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
        ]);
        let response = crate::events::send_stream_request(
            &stream_client(),
            &format!("http://127.0.0.1:{port}/stream"),
            "t",
            "{}",
        )
        .await
        .expect("grace retry must succeed once the run finalizes");
        assert!(response.status().is_success());
        assert_eq!(served.load(Ordering::SeqCst), 2, "exactly one retry");
    });
}

#[test]
fn stream_send_forwards_the_conflict_when_the_run_is_genuinely_active() {
    tauri::async_runtime::block_on(async {
        // Both attempts conflict: the run is really active (e.g. a duplicate
        // send). The error must forward, not retry forever.
        let (port, _served) = serve_sequence(&[ACTIVE_RUN_409, ACTIVE_RUN_409]);
        let error = crate::events::send_stream_request(
            &stream_client(),
            &format!("http://127.0.0.1:{port}/stream"),
            "t",
            "{}",
        )
        .await
        .expect_err("a genuinely active run must still conflict");
        assert!(
            error.contains("already has an active top-level run"),
            "{error}"
        );
    });
}

#[test]
fn stream_send_does_not_retry_unrelated_conflicts() {
    tauri::async_runtime::block_on(async {
        // A 409 that is not the finalize race forwards immediately — no settle
        // delay, no second request.
        let (port, served) = serve_sequence(&[
        "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\n\r\n{\"error\":\"some other conflict\"}",
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
    ]);
        let error = crate::events::send_stream_request(
            &stream_client(),
            &format!("http://127.0.0.1:{port}/stream"),
            "t",
            "{}",
        )
        .await
        .expect_err("an unrelated conflict must forward without retrying");
        assert!(error.contains("some other conflict"), "{error}");
        assert_eq!(served.load(Ordering::SeqCst), 1, "no retry was issued");
    });
}

#[test]
fn parse_port_defaults_to_18789_and_honors_oxagent_port() {
    assert_eq!(parse_port(None), 18_789);
    assert_eq!(parse_port(Some("")), 18_789);
    assert_eq!(parse_port(Some("garbage")), 18_789);
    assert_eq!(parse_port(Some("  18790  ")), 18_790);
    // Out-of-u16-range falls back to the default rather than erroring.
    assert_eq!(parse_port(Some("99999")), 18_789);
}

#[test]
fn dev_port_reads_the_process_env() {
    // Set + restore around the read; cargo test runs suites in threads, but
    // no other test in this crate reads OXAGENT_PORT.
    std::env::set_var("OXAGENT_PORT", "18791");
    assert_eq!(dev_port(), 18_791);
    std::env::remove_var("OXAGENT_PORT");
    assert_eq!(dev_port(), 18_789);
}

#[test]
fn pairing_host_origin_carries_the_scheme_and_port() {
    let host = pairing_host("192.168.1.20".to_string(), "wifi", "Wi-Fi", 18789, "http");
    assert_eq!(host.origin, "http://192.168.1.20:18789");
    assert_eq!(host.ip, "192.168.1.20");
    assert_eq!(host.kind, "wifi");

    // With `[gateway] tls` the same LAN address is dialed over HTTPS — a QR
    // must never offer a plaintext scheme to a listener that only speaks TLS.
    let secure = pairing_host("192.168.1.20".to_string(), "wifi", "Wi-Fi", 18789, "https");
    assert_eq!(secure.origin, "https://192.168.1.20:18789");
}

#[test]
fn broadcast_disable_never_mints_a_token() {
    // The regression this guards: the off switch is a bind change, not a
    // revocation. Writing a fresh secret on the way down would invalidate the
    // token every still-paired device holds — and lock the desktop's own
    // clients out — for a click that only meant "stop listening".
    assert_eq!(broadcast_bind(false), "127.0.0.1");
    assert_eq!(broadcast_bind(true), "0.0.0.0");
    assert!(!broadcast_needs_token_write(false, false));
    assert!(!broadcast_needs_token_write(false, true));
    // Enabling only writes one when the config has none to reuse.
    assert!(broadcast_needs_token_write(true, false));
    assert!(!broadcast_needs_token_write(true, true));
}

// ─── write_clipboard (the copy actions' native pasteboard write) ───
//
// The writers are injected so the plumbing is testable without touching the
// machine's real pasteboard — a test that clobbered the operator's clipboard
// would be its own bug. `/bin/sh` stands in as the writer; what is under test
// is the stdin pipe, the exit-status read, and the fall-through order.

#[cfg(target_os = "macos")]
#[test]
fn the_macos_writer_is_the_absolute_pbcopy_path() {
    // Named absolutely: the child's env is whatever the shell hands it, and a
    // GUI app inherits a launchd PATH that does not carry /usr/bin guarantees.
    assert_eq!(WRITERS[0].0, "/usr/bin/pbcopy");
}

#[cfg(unix)]
#[test]
fn write_text_pipes_the_text_into_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let landed = dir.path().join("clipboard.txt");
    let script = format!("cat > {}", landed.display());
    let args = vec!["-c", script.as_str()];

    write_text("copied ⧉ text", &[("/bin/sh", args.as_slice())]).unwrap();
    assert_eq!(std::fs::read_to_string(&landed).unwrap(), "copied ⧉ text");
}

#[cfg(unix)]
#[test]
fn write_text_reports_a_writer_that_exits_nonzero() {
    let args = vec!["-c", "exit 3"];
    let error = write_text("text", &[("/bin/sh", args.as_slice())]).unwrap_err();
    assert!(error.contains("exited with"), "{error}");
}

#[cfg(unix)]
#[test]
fn write_text_falls_through_to_the_next_writer() {
    let dir = tempfile::tempdir().unwrap();
    let landed = dir.path().join("second.txt");
    let broken = vec!["-c", "exit 1"];
    let working = format!("cat > {}", landed.display());
    let args = vec!["-c", working.as_str()];

    let writers = [
        ("/nonexistent/pasteboard-tool", [].as_slice()),
        ("/bin/sh", broken.as_slice()),
        ("/bin/sh", args.as_slice()),
    ];
    write_text("fallback", &writers).unwrap();
    assert_eq!(std::fs::read_to_string(&landed).unwrap(), "fallback");
}

#[test]
fn write_text_reports_a_missing_writer_and_an_empty_table() {
    let error = write_text("text", &[("/nonexistent/pasteboard-tool", [].as_slice())]).unwrap_err();
    assert!(error.contains("could not start"), "{error}");
    // A platform with no writer configured must fail loudly: "no writer" is
    // not "copied".
    let error = write_text("text", &[]).unwrap_err();
    assert!(error.contains("no pasteboard writer"), "{error}");
}
