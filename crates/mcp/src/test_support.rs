//! Test-only fixtures shared by the client and wrapper tests: a minimal MCP
//! echo server (a ~40-line Python script speaking newline-delimited JSON-RPC)
//! plus a spawner. Skips (returns `None`) when `python3` is unavailable so
//! CI stays green on minimal machines.

use std::sync::Arc;
use std::time::Duration;

use super::client::{McpClient, McpServerSpec, McpTransportSpec};

/// A minimal MCP stdio server: `initialize`, `tools/list` (ping/echo/slow/
/// boom), and `tools/call` for each. `boom` answers `isError: true`; `slow`
/// sleeps `seconds` before answering (timeout tests).
///
/// The program is a tracked `.py` beside this file rather than a string
/// literal, so it is editable and syntax-checkable as Python. Its first line
/// is empty because the raw string this replaced began with a newline, and
/// the fixture's bytes are what the tests write to their temp script.
pub(crate) const ECHO_SERVER: &str = include_str!("test_support/echo_server.py");

/// A server that emits garbage stdout before answering, to prove the reader
/// skips unparseable lines instead of dying. It re-runs the echo server it is
/// handed as `argv[1]`.
const NOISY_ECHO_SERVER: &str = include_str!("test_support/noisy_echo_server.py");

pub(crate) struct EchoServer {
    pub client: Arc<McpClient>,
    _dir: tempfile::TempDir,
}

fn python3() -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("python3");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = candidate.metadata() {
                if meta.permissions().mode() & 0o111 != 0 {
                    return Some(candidate.to_string_lossy().into_owned());
                }
            }
        }
        #[cfg(not(unix))]
        {
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Spawn the echo fixture. `mutation` rides the spec into the wrapper gate;
/// `request_timeout_secs` bounds each request (timeout tests use 1).
pub(crate) async fn spawn_echo_server(
    mutation: bool,
    request_timeout_secs: u64,
) -> Option<EchoServer> {
    let python = python3()?;
    let dir = tempfile::tempdir().ok()?;
    let script = dir.path().join("echo_server.py");
    std::fs::write(&script, ECHO_SERVER).ok()?;
    let spec = McpServerSpec {
        name: "echo".to_string(),
        enabled: true,
        mutation,
        request_timeout: Duration::from_secs(request_timeout_secs),
        startup_timeout: Duration::from_secs(10),
        transport: McpTransportSpec::Stdio {
            command: python,
            args: vec![script.to_string_lossy().into_owned()],
            cwd: None,
            env: Vec::new(),
        },
    };
    let client = McpClient::spawn(&spec).await.ok()?;
    Some(EchoServer { client, _dir: dir })
}

/// Spawn the noisy fixture (garbage stdout line before protocol answers).
pub(crate) async fn spawn_noisy_server() -> Option<EchoServer> {
    let python = python3()?;
    let dir = tempfile::tempdir().ok()?;
    let script = dir.path().join("echo_server.py");
    std::fs::write(&script, ECHO_SERVER).ok()?;
    let wrapper = dir.path().join("noisy_server.py");
    std::fs::write(&wrapper, NOISY_ECHO_SERVER).ok()?;
    let spec = McpServerSpec {
        name: "noisy".to_string(),
        enabled: true,
        mutation: false,
        request_timeout: Duration::from_secs(5),
        startup_timeout: Duration::from_secs(10),
        transport: McpTransportSpec::Stdio {
            command: python,
            args: vec![
                wrapper.to_string_lossy().into_owned(),
                script.to_string_lossy().into_owned(),
            ],
            cwd: None,
            env: Vec::new(),
        },
    };
    let client = McpClient::spawn(&spec).await.ok()?;
    Some(EchoServer { client, _dir: dir })
}
