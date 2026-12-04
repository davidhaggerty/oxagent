//! Workspace listener probe: who is already listening on this machine's TCP
//! ports, and which of those processes belong to the session workspace.
//!
//! The duplicate-dev-server failure this exists for: a workspace's `next
//! dev` (or vite/uvicorn/…) is still running from an earlier session, the
//! model launches a second one, the framework detects the same-directory
//! server and refuses ("Another next dev server is already running"), the
//! launch bounces to a random port and reads as a broken start. The agent's
//! ad-hoc `socket`/`curl` probes are unreliable under the sandbox — loopback
//! connects are denied without `network: true`, so port checks EPERM or lie.
//! The platform therefore answers the question itself: the probe runs in the
//! gateway process (no sandbox, no approval), and the result rides the
//! volatile post-history tail every turn, so "is a server already up" is
//! answered before the model reaches for a launch command.
//!
//! Best-effort by contract: any enumeration failure (no lsof, restricted
//! /proc, unsupported platform) yields `None` and the tail simply carries no
//! ports line. Never an error surface.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One listening TCP socket, reduced to what the brief line needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListenerRow {
    pub port: u16,
    pub pid: u32,
    pub command: String,
}

/// TTL for the process-wide probe cache. Context builds happen more often
/// than ports change (every model turn, plus mid-run tail refreshes), and
/// `lsof` costs tens of milliseconds; a short cache keeps benchmark runs and
/// swarm waves from shelling out per build without going stale mid-turn.
const CACHE_TTL: Duration = Duration::from_secs(2);

type CacheEntry = (Instant, Option<String>);
static CACHE: std::sync::OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = std::sync::OnceLock::new();

fn cache() -> &'static Mutex<HashMap<PathBuf, (Instant, Option<String>)>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The rendered ports line for `workspace`, or `None` when nothing is
/// listening (or enumeration is unavailable). Cached per workspace for
/// [`CACHE_TTL`]. Blocking — call through `spawn_blocking` from async code.
pub(crate) fn workspace_listeners_line(workspace: &Path) -> Option<String> {
    let now = Instant::now();
    if let Ok(cache) = cache().lock() {
        if let Some((at, line)) = cache.get(workspace) {
            if now.duration_since(*at) < CACHE_TTL {
                return line.clone();
            }
        }
    }
    let line = render_listeners_line(workspace);
    if let Ok(mut cache) = cache().lock() {
        // A stale-entry sweep keyed by absolute count: workspaces in flight
        // are few (sessions + swarm children); anything beyond that is a leak.
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(workspace.to_path_buf(), (Instant::now(), line.clone()));
    }
    line
}

fn render_listeners_line(workspace: &Path) -> Option<String> {
    let rows = probe_listeners()?;
    if rows.is_empty() {
        return None;
    }
    let canonical = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let pid_list = rows
        .iter()
        .map(|row| row.pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let cwds: HashMap<u32, Option<PathBuf>> = listener_cwds(&pid_list).into_iter().collect();
    let owns_workspace = |pid: u32| -> bool {
        cwds.get(&pid)
            .and_then(|cwd| cwd.as_ref())
            .is_some_and(|cwd| {
                let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.clone());
                cwd.starts_with(&canonical)
            })
    };
    format_listeners_line(&rows, &owns_workspace)
}

/// Pure formatting seam: workspace-owned listeners lead, then the rest by
/// port, one row per port (a dual-stack server repeats rows per stack),
/// capped at six entries with a trailing count.
pub(crate) fn format_listeners_line(
    rows: &[ListenerRow],
    owns_workspace: &impl Fn(u32) -> bool,
) -> Option<String> {
    let mut rows: Vec<ListenerRow> = rows.to_vec();
    rows.sort_by(|a, b| {
        let owned = usize::from(owns_workspace(b.pid)).cmp(&usize::from(owns_workspace(a.pid)));
        owned.then(a.port.cmp(&b.port)).then(a.pid.cmp(&b.pid))
    });
    let mut seen: Vec<u16> = Vec::new();
    let mut entries: Vec<String> = Vec::new();
    let mut overflow = 0usize;
    for row in &rows {
        if seen.contains(&row.port) {
            continue;
        }
        seen.push(row.port);
        if entries.len() >= 6 {
            overflow += 1;
            continue;
        }
        let mut entry = format!(":{} {} pid {}", row.port, row.command, row.pid);
        if owns_workspace(row.pid) {
            entry.push_str(" (this workspace)");
        }
        entries.push(entry);
    }
    if entries.is_empty() {
        return None;
    }
    if overflow > 0 {
        entries.push(format!("… {overflow} more"));
    }
    let mut line = format!("Listening: {}", entries.join("; "));
    if entries
        .iter()
        .any(|entry| entry.contains("(this workspace)"))
    {
        line.push_str(
            ". A dev server for this workspace is already up — reuse it or stop \
             the pid; do not launch a duplicate.",
        );
    }
    Some(line)
}

/// Enumerate TCP listeners. Own process excluded (the gateway itself listens).
#[cfg(target_os = "macos")]
fn probe_listeners() -> Option<Vec<ListenerRow>> {
    let output = run_lsof(&["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])?;
    let mut rows = parse_lsof_listeners(&output);
    let own = std::process::id();
    rows.retain(|row| row.pid != own);
    Some(rows)
}

#[cfg(target_os = "linux")]
fn probe_listeners() -> Option<Vec<ListenerRow>> {
    let mut rows =
        parse_proc_net_tcp(&std::fs::read_to_string("/proc/net/tcp").ok()?).unwrap_or_default();
    if let Ok(table) = std::fs::read_to_string("/proc/net/tcp6") {
        rows.extend(parse_proc_net_tcp(&table).unwrap_or_default());
    }
    if rows.is_empty() {
        return None;
    }
    // inode → owning pid: one /proc scan, no per-pid probing. The parser
    // stashes the socket inode in `command` because the kernel tables carry
    // no process name; resolve pid and name here.
    let mut inode_owners: HashMap<String, u32> = HashMap::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_str().unwrap_or("").parse::<u32>() else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(link) = std::fs::read_link(fd.path()) {
                if let Some(inode) = link
                    .to_str()
                    .and_then(|s| s.strip_prefix("socket:["))
                    .and_then(|s| s.strip_suffix(']'))
                {
                    inode_owners.insert(inode.to_string(), pid);
                }
            }
        }
    }
    let own = std::process::id();
    let mut resolved: Vec<ListenerRow> = Vec::new();
    for row in rows {
        let Some(pid) = inode_owners.get(&row.command).copied() else {
            continue;
        };
        if pid == own {
            continue;
        }
        let command = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|path| path.to_str().map(str::to_string))
            .or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
            .map(|name| name.trim().rsplit('/').next().unwrap_or("").to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        resolved.push(ListenerRow {
            port: row.port,
            pid,
            command,
        });
    }
    Some(resolved)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn probe_listeners() -> Option<Vec<ListenerRow>> {
    // Windows: no sandbox rung either, so the duplicate-launch guard has no
    // deny-by-default failure to mitigate; the tail simply carries no ports
    // line rather than shelling out to netstat.
    None
}

/// Map pids to current working directories (macOS `lsof` field mode).
#[cfg(target_os = "macos")]
fn listener_cwds(pids: &str) -> Vec<(u32, Option<PathBuf>)> {
    let output = run_lsof(&["-a", "-p", pids, "-d", "cwd", "-F", "pn"]).unwrap_or_default();
    parse_lsof_cwds(&output)
}

#[cfg(target_os = "linux")]
fn listener_cwds(pids: &str) -> Vec<(u32, Option<PathBuf>)> {
    pids.split(',')
        .filter_map(|pid| pid.parse::<u32>().ok())
        .map(|pid| {
            let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
            (pid, cwd)
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn listener_cwds(_pids: &str) -> Vec<(u32, Option<PathBuf>)> {
    Vec::new()
}

/// Upper bound on a single `lsof` probe. The workspace brief builds this
/// line on every context build, and `lsof` walks the whole process table and
/// socket list: on a stuck network mount or a loaded machine it can hang,
/// and this runs on a blocking-pool thread that nothing can then reclaim.
/// The line is best-effort enrichment, so past the bound the probe reports
/// nothing — exactly what a missing `lsof` already does.
#[cfg(target_os = "macos")]
const LSOF_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "macos")]
fn run_lsof(args: &[&str]) -> Option<String> {
    // GUI-launched gateways carry the launchd PATH (which includes
    // /usr/sbin); the literal fallback covers stripped-down environments.
    run_lsof_bounded("lsof", args, LSOF_TIMEOUT)
        .or_else(|| run_lsof_bounded("/usr/sbin/lsof", args, LSOF_TIMEOUT))
}

/// Spawn `program`, wait at most `timeout`, and return its stdout — killing
/// the child on expiry. `timeout` is a parameter rather than the constant
/// directly so the bound test can prove kill-on-expiry without waiting out
/// the production figure.
#[cfg(target_os = "macos")]
fn run_lsof_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    use std::io::Read;

    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                // The child is gone, so its stdout pipe is at EOF: reading it
                // now cannot block.
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_string(&mut stdout);
                }
                return Some(stdout);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
}

/// Parse `lsof -F pcn` listener output. Records repeat per socket, so a
/// dual-stack server yields two rows with one pid; port dedup happens at
/// render time. Names arrive as `*:3000`, `127.0.0.1:3000`, `[::]:3000`.
///
/// The parser is unit-tested on every platform, while only the macOS probe
/// calls it — Linux walks `/proc`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof_listeners(output: &str) -> Vec<ListenerRow> {
    let mut rows: Vec<ListenerRow> = Vec::new();
    let mut pid: Option<u32> = None;
    let mut command = String::new();
    for line in output.lines() {
        let mut chars = line.chars();
        let tag = chars.next();
        let fields = &line[1..];
        match tag {
            Some('p') => pid = fields.parse::<u32>().ok(),
            Some('c') => command = fields.to_string(),
            Some('n') => {
                let Some(port) = fields
                    .rsplit(':')
                    .next()
                    .and_then(|p| p.parse::<u16>().ok())
                else {
                    continue;
                };
                let Some(pid) = pid else { continue };
                if rows.iter().any(|row| row.pid == pid && row.port == port) {
                    continue;
                }
                rows.push(ListenerRow {
                    port,
                    pid,
                    command: command.clone(),
                });
            }
            _ => {}
        }
    }
    rows
}

/// Parse `lsof -F pn` cwd output: `p<pid>` / `n<path>` pairs. Unit-tested on
/// every platform, called only by the macOS probe.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof_cwds(output: &str) -> Vec<(u32, Option<PathBuf>)> {
    let mut pairs: Vec<(u32, Option<PathBuf>)> = Vec::new();
    let mut pid: Option<u32> = None;
    for line in output.lines() {
        let mut chars = line.chars();
        let tag = chars.next();
        let fields = &line[1..];
        match tag {
            Some('p') => pid = fields.parse::<u32>().ok(),
            Some('n') => {
                if let Some(pid) = pid.take() {
                    pairs.push((pid, Some(PathBuf::from(fields))));
                }
            }
            _ => {}
        }
    }
    pairs
}

/// Parse Linux `/proc/net/tcp{,6}`: sl rows whose state is `0A` (LISTEN).
/// Addresses are hex `HOST:PORT`; there is no command name in the table, so
/// `command` temporarily carries the socket inode for the caller's
/// `/proc/<pid>` resolution.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net_tcp(table: &str) -> Option<Vec<ListenerRow>> {
    let mut rows = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // sl local_address rem_address st ... inode
        if fields.len() < 10 || fields[3] != "0A" {
            continue;
        }
        let port = u16::from_str_radix(fields[1].rsplit(':').next()?, 16).ok()?;
        let inode = fields[9].to_string();
        rows.push(ListenerRow {
            port,
            pid: 0,
            command: inode,
        });
    }
    (!rows.is_empty()).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::BufRead;

    /// The brief's listener probe is best-effort enrichment that runs on a
    /// blocking-pool thread, so a hung `lsof` must cost the bound and not a
    /// thread that nothing can reclaim. `sleep` stands in for a probe that
    /// never returns: the bound has to fire near itself, not after the sleep.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_hung_lsof_probe_is_killed_at_its_bound() {
        let started = Instant::now();
        let output = run_lsof_bounded("/bin/sleep", &["5"], Duration::from_secs(1));
        let elapsed = started.elapsed();

        assert!(
            output.is_none(),
            "a probe that never finishes must report nothing, exactly like a missing lsof"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "the bound must fire near 1s, not wait out the 5s sleep (took {elapsed:?})"
        );
    }

    /// The bound must not cost the normal case: a probe that finishes
    /// quickly still returns its stdout.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_quick_probe_returns_its_output_within_the_bound() {
        let output = run_lsof_bounded("/bin/echo", &["listening"], LSOF_TIMEOUT);
        assert_eq!(output.as_deref(), Some("listening\n"));
    }

    #[test]
    fn lsof_listener_records_dedup_by_pid_and_port() {
        let output = "p26159\ncnext-server\nn*:3000\np26159\ncnext-server\nn[::]:3000\n\
                      p808\ncvite\nn127.0.0.1:5173\n";
        let rows = parse_lsof_listeners(output);
        assert_eq!(rows.len(), 2, "dual-stack duplicate collapses: {rows:?}");
        assert_eq!(rows[0].port, 3000);
        assert_eq!(rows[0].command, "next-server");
        assert_eq!(rows[1].port, 5173);
        assert_eq!(rows[1].pid, 808);
    }

    #[test]
    fn lsof_listener_lines_without_a_port_are_skipped() {
        let output = "p26159\ncnext-server\nnN/A\nn*:3000\n";
        let rows = parse_lsof_listeners(output);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].port, 3000);
    }

    #[test]
    fn lsof_cwd_pairs_parse_in_order() {
        let output = "p26159\nn/Users/example/Developer/sample_project\np808\nn/opt/somewhere\n";
        let pairs = parse_lsof_cwds(output);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].0, 26159);
        assert_eq!(
            pairs[0].1.as_deref(),
            Some(Path::new("/Users/example/Developer/sample_project"))
        );
        assert_eq!(pairs[1].0, 808);
    }

    #[test]
    fn proc_net_table_yields_listen_rows_with_hex_ports() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when \
                     retrnsmt   uid  timeout inode\n   0: 0100007F:0BB8 00000000:0000 \
                     0A 00000000:00000000 00:00000000 00000000  1000        0 12345\n";
        let rows = parse_proc_net_tcp(table).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].port, 3000, "0xBB8 hex is 3000 decimal");
        assert_eq!(rows[0].command, "12345");
    }

    #[test]
    fn formatted_line_flags_workspace_owned_and_caps_overflow() {
        let rows = |ports: &[u16]| -> Vec<ListenerRow> {
            ports
                .iter()
                .enumerate()
                .map(|(index, port)| ListenerRow {
                    port: *port,
                    pid: 1000 + index as u32,
                    command: format!("srv{}", index),
                })
                .collect()
        };
        let owned = |pid: u32| pid == 1000;
        let line = format_listeners_line(&rows(&[3000, 8080]), &owned).expect("line");
        assert!(
            line.starts_with(
                "Listening: :3000 srv0 pid 1000 (this workspace); :8080 srv1 pid 1001"
            ),
            "owned leads, others follow by port: {line}"
        );
        assert!(line.contains("do not launch a duplicate"));

        let foreign = format_listeners_line(&rows(&[3000]), &|_| false).expect("line");
        assert!(!foreign.contains("(this workspace)"));
        assert!(!foreign.contains("do not launch a duplicate"));

        let many =
            format_listeners_line(&rows(&[1, 2, 3, 4, 5, 6, 7, 8]), &|_| false).expect("line");
        assert!(many.contains("… 2 more"), "cap at six entries: {many}");
    }

    #[test]
    fn empty_rows_render_nothing() {
        assert!(format_listeners_line(&[], &|_| false).is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn live_loopback_listener_is_visible_to_the_probe() {
        // The listener must belong to a DIFFERENT process: `probe_listeners`
        // excludes the own pid (the gateway's own listener is not brief
        // material), and an in-test TcpListener would filter itself out.
        let mut child = std::process::Command::new("python3")
            .args([
                "-c",
                "import socket, sys, time; s = socket.socket(); \
                 s.bind(('127.0.0.1', 0)); s.listen(1); \
                 print(s.getsockname()[1], flush=True); time.sleep(20)",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn listener helper");
        let port: u16 = {
            // One line, not to-EOF: the helper holds stdout open for its
            // whole sleep, and a to-EOF read would only return after the
            // process (and its listener) is gone.
            let mut line = String::new();
            std::io::BufReader::new(child.stdout.as_mut().expect("piped"))
                .read_line(&mut line)
                .expect("read helper port");
            line.trim().parse().expect("helper prints a port")
        };
        let rows = probe_listeners().expect("probe");
        let seen = rows.iter().any(|row| row.port == port);
        child.kill().expect("kill listener helper");
        child.wait().expect("reap listener helper");
        assert!(
            seen,
            "probe must see another process's loopback listener on :{port}"
        );
    }
}
