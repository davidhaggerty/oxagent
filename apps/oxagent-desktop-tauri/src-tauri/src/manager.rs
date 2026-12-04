//! The gateway supervisor: the managed `GatewayManager` (spawn/ensure/stop
//! lifecycle around the bundled `oxmark` binary), the process liveness
//! helpers it uses, and the gateway auth-token commands + minting.

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tauri::State;

use super::gateway_log::{capture_stderr, startup_failure_context, GatewayLogWriter};
use crate::client_mode;

/// The retired factory-default token. Configs still carrying it are treated
/// as token-less everywhere (the gateway generates a per-boot secret).
const RETIRED_TOKEN_SENTINEL: &str = "change-me-in-production";

/// The error surfaced when a healthy gateway is on the port but is NOT ours.
/// Named "foreign" rather than "stale": the gateway answers /health fine —
/// it just authenticates against a different config (typically a leftover
/// loop/test gateway started with `-c /tmp/...`).
pub(crate) fn foreign_gateway_error(port: u16) -> String {
    let stop_hint = if cfg!(windows) {
        format!("Stop it (`netstat -ano | findstr :{port}` to find the PID, then `taskkill /PID <pid> /F` on Windows)")
    } else {
        format!("Stop it (`lsof -ti :{port} | xargs kill` on macOS/Linux)")
    };
    format!(
        "A gateway is already listening on port {port}, but it is not this app's gateway — \
         it rejected OxAgent's credentials (likely started with a different config, e.g. a \
         leftover loop or test gateway). {stop_hint} or move it to another port, then restart OxAgent."
    )
}

/// How far back the breaker looks when counting failed spawn attempts.
const SPAWN_BREAKER_WINDOW: Duration = Duration::from_secs(30);
/// Failed spawn attempts inside the window that trip the breaker.
const SPAWN_BREAKER_TRIP_ATTEMPTS: usize = 3;
/// How long a tripped breaker refuses respawn attempts.
const SPAWN_BREAKER_COOLDOWN: Duration = Duration::from_secs(20);

/// Consecutive-failure breaker over the gateway spawn path. When the child
/// exits during startup (a bad config, an unwritable data dir), every
/// frontend request re-enters the supervision path and respawns the child —
/// bounded only per request, so a broken config spin-spawns gateways for as
/// long as the app is open. The breaker counts [`spawn_and_wait`] failures
/// inside [`SPAWN_BREAKER_WINDOW`]; at [`SPAWN_BREAKER_TRIP_ATTEMPTS`] it
/// refuses further attempts for [`SPAWN_BREAKER_COOLDOWN`]. Any successful
/// availability check resets it.
#[derive(Default)]
pub(crate) struct SpawnBreaker {
    /// Timestamps of recent spawn failures, pruned to the window.
    failed_at: Vec<std::time::Instant>,
    /// While set and in the future, respawn attempts are refused.
    open_until: Option<std::time::Instant>,
}

impl SpawnBreaker {
    /// Remaining cooldown when the breaker is open, `None` when attempts may
    /// proceed. An expired cooldown clears itself here.
    fn blocked_for(&mut self) -> Option<Duration> {
        let now = std::time::Instant::now();
        match self.open_until {
            Some(until) if until > now => Some(until - now),
            Some(_) => {
                self.open_until = None;
                None
            }
            None => None,
        }
    }

    fn record_failure(&mut self) {
        self.record_failure_at(std::time::Instant::now());
    }

    fn record_failure_at(&mut self, at: std::time::Instant) {
        self.failed_at
            .retain(|previous| at.duration_since(*previous) < SPAWN_BREAKER_WINDOW);
        self.failed_at.push(at);
        if self.failed_at.len() >= SPAWN_BREAKER_TRIP_ATTEMPTS {
            self.open_until = Some(at + SPAWN_BREAKER_COOLDOWN);
            self.failed_at.clear();
        }
    }

    fn reset(&mut self) {
        self.failed_at.clear();
        self.open_until = None;
    }
}

#[derive(Clone)]
pub(crate) struct GatewayManager {
    pub(crate) binary: PathBuf,
    pub(crate) config_dir: PathBuf,
    /// Loopback port the supervised gateway answers on: `OXAGENT_PORT` when
    /// set (isolated dev profile), else the 18789 the config ships with.
    pub(crate) port: u16,
    pub(crate) child: Arc<Mutex<Option<Child>>>,
    pub(crate) stderr: Arc<Mutex<String>>,
    /// Serializes the whole availability/stop lifecycle. Without this, the
    /// burst of concurrent startup fetches (`loadCore` fires 5 `gateway()`
    /// calls in a `Promise.all`) each independently run `ensure_available` and
    /// race into spawn-and-kill cycles that tear the gateway down mid-startup.
    pub(crate) supervisor: Arc<Mutex<()>>,
    /// Set once `ensure_available`'s full path has confirmed a healthy,
    /// supervised gateway — the fast path every proxied request checks before
    /// doing any probing. Maintained by the supervisor: set on a confirmed
    /// available gateway, cleared by `stop()` and by the request path when a
    /// connection is refused (`note_gateway_unreachable`). The full
    /// availability path (supervisor lock, PID-file read, /health TCP probe)
    /// ran before EVERY request otherwise — a per-request floor of one extra
    /// TCP round trip plus filesystem work.
    pub(crate) ready: Arc<AtomicBool>,
    /// Set once `stop()` has run, so a re-dispatch from RunEvent::Exit is a
    /// no-op rather than a second `kill`/`remove_file` pass.
    pub(crate) stopped: Arc<AtomicBool>,
    /// Refuses respawn attempts while the child keeps dying during startup —
    /// without it every proxied request re-enters the spawn path. See
    /// [`SpawnBreaker`].
    pub(crate) spawn_breaker: Arc<Mutex<SpawnBreaker>>,
    /// Shared pooled HTTP client for the REST proxy. Keep-alive connections
    /// to the supervised gateway are reused across requests instead of paying
    /// TCP connect/teardown per hop; reqwest's pool owns idle-connection
    /// hygiene. Built via [`build_http_client`].
    pub(crate) http: reqwest::Client,
    /// Shared HTTP client for the five SSE stream commands (chat send, swarm,
    /// router, goal, oxloop re-attach): same loopback shape plus a connect
    /// timeout, no overall timeout (a long generation must not be cut off
    /// mid-stream). One client per process: construction is builder + pool
    /// init, and re-attach fires on every session switch onto a live run, so
    /// per-invocation builds would pay that on each attach.
    pub(crate) stream_http: reqwest::Client,
    /// The paired remote gateway when the app runs in client mode
    /// (`remote-host` present in the config dir). `None` is local mode: this
    /// app supervises its own gateway. In client mode the spawn path never
    /// runs — see [`GatewayManager::ensure_available`].
    pub(crate) remote: Arc<Mutex<Option<client_mode::RemoteTarget>>>,
}

/// One client per process for every gateway REST hop: direct (no system
/// proxy) and uncompressed (no Accept-Encoding is ever set — see the proxy
/// module comment for the loopback-compression decision). The pool is capped
/// (8 idle per host, 30s idle timeout) so request bursts cannot stack
/// keep-alive sockets faster than reqwest retires them — idle loopback
/// sockets are file descriptors, and the shell runs under launchd's small
/// default descriptor budget.
pub(crate) fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("Failed to build HTTP client: {error}"))
}

/// One client per process for the SSE streams (see
/// `GatewayManager::stream_http`). The connect timeout guards establishment
/// only; no request timeout — a stream stays open for the whole generation.
/// Same pool cap as the REST client: five long-lived streams are expected,
/// a socket pile-up behind them is not.
pub(crate) fn build_stream_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .no_proxy()
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("Failed to build HTTP client: {error}"))
}

impl GatewayManager {
    /// The current client-mode target, if any.
    pub(crate) fn remote_target(&self) -> Option<client_mode::RemoteTarget> {
        self.remote.lock().ok()?.clone()
    }

    /// Swap the client-mode target (connect/disconnect). Takes effect on the
    /// next resolved hop — the readiness flag is cleared so a stale "local
    /// gateway ready" mark can't shortcut the first probe of the new target.
    pub(crate) fn set_remote_target(&self, target: Option<client_mode::RemoteTarget>) {
        if let Ok(mut slot) = self.remote.lock() {
            *slot = target;
        }
        self.ready.store(false, Ordering::Release);
    }

    /// Resolve the `base_url` the frontend sent into a bridge target.
    /// Loopback is always allowed — the supervised-gateway path. Anything
    /// else must name the paired remote gateway exactly: the shell never
    /// becomes an open proxy, and a stale `oxagent.gatewayUrl` left in the
    /// webview's localStorage cannot redirect hops after a disconnect.
    pub(crate) fn resolve_gateway_host(&self, base_url: &str) -> Result<(String, u16), String> {
        let (host, port) = client_mode::parse_gateway_url(base_url)?;
        if matches!(host.as_str(), "127.0.0.1" | "localhost") {
            return Ok((host, port));
        }
        let paired = self.remote_target();
        if paired.is_some_and(|t| t.host == host && t.port == port) {
            return Ok((host, port));
        }
        Err("Gateway URL must use localhost or the paired remote gateway".to_string())
    }

    /// The bundled binary's version, compiled in from the workspace Cargo.toml.
    /// The gateway reports its own version via `/api/v1/info`; if they differ,
    /// the running gateway is from a different (stale) build and we restart it.
    pub(crate) const EXPECTED_VERSION: &'static str = env!("CARGO_PKG_VERSION");
    /// The bundled binary's build id (short git hash at shell build time — the
    /// same emitter the gateway crate's build.rs runs). Compared beside the
    /// version because `0.4.0` spans weeks of commits: version equality alone
    /// cannot see that a leftover gateway predates the bundled binary, and a
    /// stale same-version gateway was adopted instead of restarted.
    pub(crate) const EXPECTED_BUILD_ID: &'static str = env!("OXAGENT_BUILD_ID");

    pub(crate) fn ensure_available(&self, host: &str, port: u16) -> Result<(), String> {
        // Client mode: the gateway lives on the paired host. Probe its health
        // and never enter the local supervision path — this Mac is not a
        // host, and spawn/PID-file work here could disturb a local gateway
        // left over from a previous local-mode run.
        if let Some(remote) = self.remote_target() {
            return self.ensure_remote_available(&remote);
        }
        // Fast path: readiness confirmed once + the supervised child still
        // alive (a cheap try_wait — no TCP, no filesystem). Everything else
        // falls through to the full supervision path, which re-arms the flag
        // on success. A dead child reaps here and forces the full path, so a
        // crashed gateway still respawns on the next request.
        if self.ready.load(Ordering::Acquire) && self.supervised_child_running() {
            return Ok(());
        }
        let result = self.ensure_available_supervised(host, port);
        if result.is_ok() {
            self.ready.store(true, Ordering::Release);
        }
        result
    }

    /// Client-mode availability: a health probe of the paired gateway with
    /// the same ready-flag fast path the supervised mode uses. A refused
    /// probe clears the flag so the next hop re-probes (the mini may have
    /// come back), and the error names the fix — the mini's gateway is not
    /// something this process can restart.
    fn ensure_remote_available(&self, remote: &client_mode::RemoteTarget) -> Result<(), String> {
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        if gateway_available(&remote.host, remote.port) {
            self.ready.store(true, Ordering::Release);
            return Ok(());
        }
        self.ready.store(false, Ordering::Release);
        Err(format!(
            "The paired gateway at {}:{} is not answering — check that the other Mac is awake \
             and running OxAgent, and that this Mac is on its network (Wi-Fi or Tailnet).",
            remote.host, remote.port
        ))
    }

    /// Fast-path invalidation from the request path: a refused connection
    /// means the gateway is not answering even though readiness said it was
    /// (killed from outside between checks, a wedged bind). Clear the flag so
    /// the next request re-runs the full supervision path instead of trusting
    /// the stale mark. No respawn here — the request that failed surfaces its
    /// error; the NEXT one brings the gateway back (the same recovery shape
    /// the pre-flag ensure_available had).
    pub(crate) fn note_gateway_unreachable(&self) {
        self.ready.store(false, Ordering::Release);
    }

    fn ensure_available_supervised(&self, host: &str, port: u16) -> Result<(), String> {
        // Hold the supervisor lock across the ENTIRE availability check + spawn
        // + readiness poll. Without this, the burst of concurrent startup
        // fetches (loadCore's Promise.all) each independently probe, spawn, and
        // stop the gateway, racing into spawn-and-kill cycles. With it, the
        // first caller brings the gateway up while the rest block briefly, then
        // find it ready and return.
        //
        // The readiness poll can legitimately take seconds on a cold start, so
        // this serializes startup but is cheap in steady state (a single
        // gateway_available() probe, then Ok).
        let _guard = self
            .supervisor
            .lock()
            .map_err(|poisoned| poisoned.to_string())?;

        // The breaker check runs before anything that could respawn: once it
        // is open, each incoming request must find the refusal here rather
        // than spawn another doomed child.
        if let Some(error) = self.breaker_refusal() {
            return Err(error);
        }

        // Clean up a stale PID file from a crashed predecessor before doing
        // anything else. If the PID file points at a dead process, remove it so
        // we don't confuse later stop logic.
        self.cleanup_stale_pid();

        if gateway_available(host, port) {
            // Something is answering /health. Only our own supervised child is
            // adoptable — it carries the parent watchdog we armed at spawn.
            // Anything else answering with OUR token+version (a previous app
            // run's leftover, a crash orphan, a terminal start on this config)
            // is replaced, never adopted: an unsupervised gateway survives
            // every unclean app exit (force-quit, crash, logout kill — the
            // paths where RunEvent::Exit and its stop() never run), which was
            // the recurring "I closed the app but the gateway is still
            // running" leak. A gateway we cannot authenticate is foreign:
            // fail closed with the fix spelled out instead of a silently
            // broken window.
            if self.supervised_child_running() {
                self.reset_spawn_breaker();
                return Ok(());
            }
            if self.gateway_version_matches(host, port) {
                self.replace_unsupervised_gateway(host, port)?;
            } else if self.pid_file_gateway_alive() {
                // Stale-version build of our own gateway. Stop it; if the port
                // is still held afterwards by something ours-flavored, replace
                // that too.
                self.stop_pid_file_gateway();
                if gateway_available(host, port) {
                    if self.gateway_version_matches(host, port) {
                        self.replace_unsupervised_gateway(host, port)?;
                    } else {
                        return Err(foreign_gateway_error(port));
                    }
                }
            } else {
                return Err(foreign_gateway_error(port));
            }
        }

        // Try the spawn + readiness poll up to twice. The first attempt can
        // race an orphaned gateway from a prior (crashed) run squatting on the
        // port: the new child fails to bind and exits immediately. On that
        // exit, replace whatever ours-flavored gateway holds the port (which
        // frees it) and retry once before surfacing the error. A single retry —
        // we don't loop indefinitely; a genuinely broken gateway surfaces
        // after two attempts with its real stderr (see spawn_and_wait's
        // drain).
        match self.spawn_and_wait(host, port) {
            Ok(()) => {
                self.reset_spawn_breaker();
                Ok(())
            }
            Err(first_err) => {
                // The gateway exited during startup. An orphan on the port is
                // the usual cause — replace it and retry. If nothing ours was
                // squatting, the replacement is a no-op and the retry surfaces
                // the real failure.
                self.record_spawn_failure();
                if gateway_available(host, port) && self.gateway_version_matches(host, port) {
                    self.replace_unsupervised_gateway(host, port)?;
                } else {
                    self.stop_pid_file_gateway();
                    thread::sleep(Duration::from_millis(300));
                }
                match self.spawn_and_wait(host, port) {
                    Ok(()) => {
                        self.reset_spawn_breaker();
                        Ok(())
                    }
                    Err(second_err) => {
                        self.record_spawn_failure();
                        // Prefer the second (more recent) error, which carries the
                        // drained stderr from the retry. The first error is included
                        // as context only if the second has no stderr suffix.
                        if second_err.contains(": ") || !first_err.contains(": ") {
                            Err(second_err)
                        } else {
                            Err(format!("{second_err} (first attempt: {first_err})"))
                        }
                    }
                }
            }
        }
    }

    /// The refusal error while the spawn breaker is open — the distinct
    /// "keeps failing to start" message the gateway-down banner surfaces.
    fn breaker_refusal(&self) -> Option<String> {
        let mut breaker = self.spawn_breaker.lock().ok()?;
        let remaining = breaker.blocked_for()?;
        Some(format!(
            "The bundled gateway keeps failing to start — {SPAWN_BREAKER_TRIP_ATTEMPTS} spawn \
             attempts failed within {}s; waiting {}s before trying again. The captured \
             startup output is in gateway.log in the OxAgent config directory.",
            SPAWN_BREAKER_WINDOW.as_secs(),
            remaining.as_secs().max(1),
        ))
    }

    fn record_spawn_failure(&self) {
        if let Ok(mut breaker) = self.spawn_breaker.lock() {
            breaker.record_failure();
        }
    }

    fn reset_spawn_breaker(&self) {
        if let Ok(mut breaker) = self.spawn_breaker.lock() {
            breaker.reset();
        }
    }

    /// Spawn the bundled gateway (if not already running) and poll `/health`
    /// until it answers or the child exits. Returns `Ok(())` once healthy, or
    /// an error string carrying the gateway's captured stderr so the death
    /// reason is visible in the panic message.
    ///
    /// On a detected exit, waits briefly for the stderr pump thread to drain the
    /// child's final output before reading it. Without that drain, a
    /// fast-failing gateway (e.g. a bind error that exits in <250ms) has its
    /// death reason swallowed by the pump race — the pipe buffer holds the text
    /// but the reader thread hasn't been scheduled yet when `try_wait` fires.
    fn spawn_and_wait(&self, host: &str, port: u16) -> Result<(), String> {
        let mut child = self.child.lock().map_err(|error| error.to_string())?;
        if child
            .as_mut()
            .is_some_and(|process| process.try_wait().ok().flatten().is_some())
        {
            *child = None;
        }
        if child.is_none() {
            // Spawning a new child clears the stopped flag so the new gateway's
            // lifecycle (and a later app-exit stop) runs normally.
            self.stopped.store(false, Ordering::SeqCst);
            // A fresh spawn starts a fresh stderr buffer so a prior run's output
            // doesn't leak into this attempt's error message.
            if let Ok(mut buf) = self.stderr.lock() {
                buf.clear();
            }
            // Mint this app run's gateway token and hand it to the child via
            // env: every respawn within this run (crash retry, the
            // rebuild-gateway flow) reuses the SAME secret, so the webview's
            // bootstrapped token never goes stale mid-session. The gateway
            // republishes it to the token file after binding, so CLI clients
            // resolve the same value. Written here too so the health-poll /
            // version-check window already sees the final token.
            let session_token = load_or_mint_gateway_token(&self.config_dir);
            let mut process = Command::new(&self.binary)
                .arg("gateway")
                .arg("start")
                // Couple the gateway's lifetime to this app: its parent
                // watchdog polls our PID and runs the gateway's graceful
                // shutdown when we disappear — covering force-quit and crash
                // paths where the RunEvent::Exit cleanup that normally kills
                // the child never runs.
                .arg("--parent-pid")
                .arg(std::process::id().to_string())
                // Plain-text tracing lines: the tee'd gateway.log is grepped
                // and read as a file, where ANSI escapes are noise.
                .env("OXAGENT_NO_ANSI_LOG", "1")
                .env("OXAGENT_GATEWAY_TOKEN", &session_token)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| {
                    format!(
                        "Failed to start bundled gateway {}: {error}",
                        self.binary.display()
                    )
                })?;
            if let Some(stderr) = process.stderr.take() {
                let captured = Arc::clone(&self.stderr);
                // Tee the gateway's stderr into a persisted, rotating log so
                // mid-session failures (which never reach the in-memory
                // buffer's startup-failure consumer) leave an on-disk trace.
                // Plain-text mode keeps the file greppable; the gateway
                // stamps every tracing line with its own timestamp.
                let mut log = GatewayLogWriter::new(self.config_dir.join("gateway.log"));
                log.append(
                    format!(
                        "--- gateway child spawned (pid {}, version {}, build {}) ---\n",
                        process.id(),
                        GatewayManager::EXPECTED_VERSION,
                        GatewayManager::EXPECTED_BUILD_ID
                    )
                    .as_bytes(),
                );
                thread::spawn(move || capture_stderr(stderr, captured, log));
            }
            *child = Some(process);
        }
        drop(child);

        for _ in 0..120 {
            if gateway_available(host, port) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(250));
            let mut child = self.child.lock().map_err(|error| error.to_string())?;
            if child
                .as_mut()
                .is_some_and(|process| process.try_wait().ok().flatten().is_some())
            {
                *child = None;
                // Give the stderr pump a moment to drain the child's final
                // output before reading it — without this, a fast-failing
                // gateway (e.g. a bind error that exits in <250ms) has its
                // death reason swallowed by the pump race, leaving the error
                // message with no diagnostic suffix.
                thread::sleep(Duration::from_millis(300));
                return Err(format!(
                    "The bundled gateway exited during startup{}",
                    startup_failure_context(&self.stderr)
                ));
            }
        }
        Err("Timed out waiting for the bundled gateway to start".to_string())
    }

    /// Query `/api/v1/info` and compare the gateway's reported version against
    /// the bundled binary's version. Returns `true` if they match (safe to
    /// adopt), `false` if they differ or the query fails (restart to be safe).
    ///
    /// `/api/v1/info` is auth-gated, so we read the token from the config file
    /// The token this desktop should present to the gateway: the config's
    /// explicit token when set, otherwise the per-boot generated token the
    /// gateway publishes to `<config_dir>/gateway-token` after binding.
    /// `None` when neither exists (no gateway of ours has booted yet).
    pub(crate) fn effective_gateway_token(&self) -> Option<String> {
        self.read_gateway_token().or_else(|| self.read_token_file())
    }

    /// The generated-token file the gateway writes next to the config —
    /// the local handoff for token-less configs.
    fn read_token_file(&self) -> Option<String> {
        let content = std::fs::read_to_string(self.config_dir.join("gateway-token")).ok()?;
        let token = content.trim().to_string();
        if token.is_empty() {
            None
        } else {
            Some(token)
        }
    }

    /// Verify a healthy listener is OUR gateway: it must authenticate the
    /// token we would present AND report the bundled binary's version AND
    /// build id. Anything else — a 401 (different config/token), an
    /// unparseable response, a stale build id, or no token to present —
    /// fails CLOSED: a foreign gateway on the port must never be adopted,
    /// because every request against it would 401 and the app would render
    /// an empty window.
    pub(crate) fn gateway_version_matches(&self, host: &str, port: u16) -> bool {
        let Some(token) = self.effective_gateway_token() else {
            return false;
        };
        let request = format!(
            "GET /api/v1/info HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        let Ok(mut stream) = TcpStream::connect((host, port)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
        if stream.write_all(request.as_bytes()).is_err() {
            return false;
        }
        let mut buf = Vec::new();
        if stream.read_to_end(&mut buf).is_err() {
            return false;
        }
        let response = String::from_utf8_lossy(&buf);
        // The response is HTTP headers + JSON body. A 401 means the listener
        // runs a different token — foreign by definition.
        if !response.starts_with("HTTP/1.1 200") {
            return false;
        }
        let Some(body_start) = response.find("\r\n\r\n") else {
            return false;
        };
        let body = &response[body_start + 4..];
        let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
            return false;
        };
        Self::identity_matches(&json)
    }

    /// The parsed `/api/v1/info` body names THIS bundled binary: same version
    /// AND same build id. A gateway reporting no `build` field (a binary from
    /// before build identity shipped) reads as a mismatch — the stale branch,
    /// never a silent adopt.
    fn identity_matches(json: &serde_json::Value) -> bool {
        let version = json.get("version").and_then(|v| v.as_str());
        let build = json.get("build").and_then(|b| b.as_str());
        version == Some(Self::EXPECTED_VERSION) && build == Some(Self::EXPECTED_BUILD_ID)
    }

    /// Whether the PID file in our config dir points at a live process —
    /// the marker for "the gateway on this config is ours to replace".
    fn pid_file_gateway_alive(&self) -> bool {
        std::fs::read_to_string(self.config_dir.join("gateway.pid"))
            .ok()
            .and_then(|content| content.trim().parse::<u32>().ok())
            .map(|pid| pid > 1 && pid != std::process::id() && is_pid_running(pid))
            .unwrap_or(false)
    }

    /// Read the gateway auth token from the config file. Returns `None` if the
    /// config doesn't exist, can't be parsed, or has no usable token — the
    /// retired `change-me-in-production` sentinel counts as absent (the
    /// gateway treats configs carrying it as token-less and generates a
    /// per-boot token instead).
    pub(crate) fn read_gateway_token(&self) -> Option<String> {
        let config_path = self.config_dir.join("config.toml");
        let content = std::fs::read_to_string(&config_path).ok()?;
        // Minimal TOML parse: find the [gateway.auth] token line. We don't
        // depend on the config crate here, so a simple line scan avoids pulling
        // in a TOML parser for one field.
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("token") {
                let rest = rest.trim_start();
                if let Some(rest) = rest.strip_prefix('=') {
                    let val = rest.trim().trim_matches('"').trim_matches('\'');
                    if !val.is_empty() && val != RETIRED_TOKEN_SENTINEL {
                        return Some(val.to_string());
                    }
                }
            }
        }
        None
    }

    pub(crate) fn stop(&self) {
        // Idempotent: only RunEvent::Exit calls stop() (see main()), so the
        // flag guards against a double-dispatch on teardown. A deliberate
        // restart resets this flag via the spawn branch of ensure_available
        // before bringing a new child up.
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        // A stopped app must not serve the fast path to any in-flight request.
        self.ready.store(false, Ordering::Release);

        // Recover from a poisoned mutex (another thread panicked while holding
        // the lock) so a prior panic can't leave the gateway child orphaned.
        let mut child = match self.child.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(process) = child.as_mut() {
            terminate_gateway_child(process);
        }
        *child = None;
        drop(child);

        // Also stop any gateway registered in the PID file, regardless of
        // whether we spawned it. The child kill above is the primary path;
        // this is the belt for a lost child handle (a respawn cycle that
        // dropped the Child without reaping) and for the version-mismatch
        // replacement stop() callers. Unclean exits are covered by the
        // child's own --parent-pid watchdog, not here — no cleanup code runs
        // on those paths, which is exactly why unsupervised gateways are
        // never adopted (see ensure_available).
        self.stop_pid_file_gateway();
    }

    /// Read the PID file and kill the process it points at, then remove the
    /// file. Best-effort — used both on exit and when restarting a stale
    /// gateway. Refuses to kill PID 0, 1, or our own PID (safety guard against
    /// a stale/corrupt PID file that happens to point at a critical process).
    fn stop_pid_file_gateway(&self) {
        let pid_path = self.config_dir.join("gateway.pid");
        let Some(pid) = std::fs::read_to_string(&pid_path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        else {
            return;
        };
        // Safety: never kill PID 0, 1, or ourselves. A corrupt or hand-edited
        // PID file could contain anything.
        if pid <= 1 || pid == std::process::id() {
            let _ = std::fs::remove_file(&pid_path);
            return;
        }
        if is_pid_running(pid) {
            // Best-effort: a false return means we couldn't confirm the signal
            // landed (the kill binary itself failed to spawn). Either way we
            // proceed to remove the PID file below.
            let _sent = kill_process(pid);
            // Give it a moment to die so the port frees up for a restart.
            thread::sleep(Duration::from_millis(500));
        }
        let _ = std::fs::remove_file(&pid_path);
    }

    /// Terminate the supervised child if one is held, clearing the handle —
    /// the gateway watch's recycle step for a child that is alive but no
    /// longer answering (a wedged runtime blocks every respawn, because
    /// `spawn_and_wait` refuses to spawn while the handle lives). Same
    /// teardown shape as app exit: SIGTERM, bounded SIGKILL escalation, reap.
    /// The caller follows with [`Self::ensure_available`] to respawn; the
    /// spawn breaker bounds a child that keeps dying at startup. Returns
    /// whether a child was terminated.
    pub(crate) fn recycle_unresponsive_child(&self) -> bool {
        // Recover from a poisoned mutex the same way `stop()` does — a prior
        // panic must not leave a wedged child unreachable.
        let mut child = match self.child.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match child.as_mut() {
            Some(process) => {
                terminate_gateway_child(process);
                *child = None;
                true
            }
            None => false,
        }
    }

    /// Whether the gateway answering on the port is the child this app
    /// spawned (alive, not yet reaped). Only that child is adoptable: it
    /// carries the `--parent-pid` watchdog armed at spawn, so it cannot
    /// outlive us on any exit path.
    fn supervised_child_running(&self) -> bool {
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        child
            .as_mut()
            .is_some_and(|process| process.try_wait().ok().flatten().is_none())
    }

    /// The pid of the supervised child while it is alive (not yet reaped) —
    /// read-only, for the gateway watch's capture-before-kill diagnostics.
    /// `None` when no child is held or it has already exited.
    pub(crate) fn supervised_child_pid(&self) -> Option<u32> {
        let mut child = self.child.lock().ok()?;
        let alive = child
            .as_mut()
            .is_some_and(|process| process.try_wait().ok().flatten().is_none());
        alive.then(|| child.as_ref().expect("alive implies Some").id())
    }

    /// Replace a healthy gateway that authenticates as ours (token + version)
    /// but is NOT this app's supervised child — a previous app run's
    /// leftover, a crash orphan, or a terminal start on this config. Identity
    /// is already proven by the caller; this targets the process, terminates
    /// it (SIGTERM, escalating to SIGKILL after a grace window), and waits
    /// for the port to free so the caller's spawn binds cleanly.
    ///
    /// The LISTENER pid is the target, not the PID file: the listener is the
    /// process that must die for the port to free, while a stale-but-alive
    /// PID file entry (PID reuse) could name an innocent process. The PID
    /// file is only the fallback when the port's owner cannot be resolved.
    fn replace_unsupervised_gateway(&self, host: &str, port: u16) -> Result<(), String> {
        let pid = listener_pid(port).or_else(|| self.pid_file_alive_pid());
        let Some(pid) = pid else {
            return Err(foreign_gateway_error(port));
        };
        if pid <= 1 || pid == std::process::id() {
            return Err(format!(
                "Refusing to replace the gateway on port {port}: its pid resolves to {pid}"
            ));
        }
        let _sent = kill_process(pid);
        wait_for_process_exit(pid, Duration::from_secs(3));
        if is_pid_running(pid) {
            // Wedged past the TERM grace window. Killing the gateway outright
            // is safe — SQLite is WAL-crash-safe, startup recovery finalizes
            // interrupted runs, and a fresh child spawns immediately.
            let _forced = kill_process_force(pid);
            wait_for_process_exit(pid, Duration::from_secs(2));
        }
        wait_for_port_free(host, port, Duration::from_secs(3));
        if gateway_available(host, port) {
            return Err(format!(
                "The leftover gateway on port {port} (pid {pid}) did not stop; \
                 kill it manually (`kill {pid}`) and restart OxAgent"
            ));
        }
        Ok(())
    }

    /// The live process id named by our PID file, if any (PID > 1, not us).
    fn pid_file_alive_pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.config_dir.join("gateway.pid"))
            .ok()
            .and_then(|content| content.trim().parse::<u32>().ok())
            .filter(|pid| *pid > 1 && *pid != std::process::id() && is_pid_running(*pid))
    }

    /// Remove the PID file if it points at a dead process (a crashed
    /// predecessor). Leaves valid PID files alone.
    pub(crate) fn cleanup_stale_pid(&self) {
        let pid_path = self.config_dir.join("gateway.pid");
        if let Ok(content) = std::fs::read_to_string(&pid_path) {
            if let Ok(pid) = content.trim().parse::<u32>() {
                if !is_pid_running(pid) {
                    let _ = std::fs::remove_file(&pid_path);
                }
            } else {
                // Unparseable PID file — remove it.
                let _ = std::fs::remove_file(&pid_path);
            }
        }
    }
}

// NOTE: there is intentionally no `impl Drop for GatewayManager`.
//
// `GatewayManager` is `Clone` (each Tauri command does `manager.inner().clone()`
// to get an owned copy for `spawn_blocking`). A `Drop` impl runs on EVERY
// dropped value, not only when the last `Arc` reference is released — so a Drop
// that calls `stop()` would kill the gateway child after every single proxied
// request (the cloned manager dropped at the end of the closure). That was the
// root cause of the gateway-flap / "no providers, no config" bug: each request
// spawned a gateway, did its work, dropped its clone, and `Drop` killed the
// child before the next request could reuse it.
//
// App-teardown shutdown is handled solely by the `RunEvent::Exit` handler in
// `main()`, which calls `stop()` on the single managed instance exactly once.

/// Whether `tasklist` CSV output carries a process record.
///
/// `tasklist /FI "PID eq <n>" /FO CSV /NH` exits 0 whether or not anything
/// matched: a miss prints `INFO: No tasks are running which match the
/// specified criteria.` on stdout, a hit prints a quoted CSV row
/// (`"oxagent.exe","1234",…`). So a quoted row is the only evidence of a live
/// process — treating any non-empty output as a match reports every dead PID
/// as running.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn tasklist_reports_process(stdout: &str) -> bool {
    stdout
        .lines()
        .any(|line| line.trim_start().starts_with('"'))
}

/// Check whether a PID belongs to a running process.
pub(crate) fn is_pid_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // `kill -0` writes its own "kill: <pid>: No such process" to stderr when
        // the PID is gone. Redirect to null so that diagnostic never leaks into
        // the host terminal (it was the source of the visible spam).
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        // No `kill -0` equivalent on Windows — `tasklist` is the existence
        // probe. Assuming alive here would make `stop_pid_file_gateway`
        // taskkill whatever stale PID the file carries, so the probe must be
        // real. A no-match run still exits 0, so only a quoted CSV record
        // counts as a live process; the `INFO: No tasks…` banner does not.
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map(|out| {
                out.status.success()
                    && String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .any(|line| line.trim_start().starts_with('"'))
            })
            .unwrap_or(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Send a terminate signal to a process. SIGTERM on Unix, taskkill on Windows.
///
/// "No such process" is not an error here: the caller's goal is for the process
/// to be gone, and ESRCH means that's already the case. We silence the kill
/// binary's own stderr (it would otherwise print the diagnostic into the host
/// terminal) and report whether the process is confirmed gone.
pub(crate) fn kill_process(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match status {
            Ok(s) => s.success(),
            // Spawning kill itself failed — can't confirm, assume still alive.
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        true
    }
}

/// How long a SIGTERM'd gateway child gets to run its graceful shutdown
/// before the force kill: the gateway cancels in-flight runs, waits out its
/// own 5s drain window, finalizes interrupted rows in SQLite, and removes the
/// PID file. A gateway with nothing in flight exits well under a second, so
/// the bound only bites when there was real work to settle.
const GATEWAY_DRAIN_GRACE: Duration = Duration::from_secs(8);

/// Stop the supervised gateway child on app exit: SIGTERM first, force-kill
/// only as the backstop. The gateway's graceful shutdown — cancel in-flight
/// runs, finalize them terminal in SQLite — runs only when it receives a
/// signal it can handle; the old kill-first sequence (SIGKILL via the child
/// handle) skipped all of it, which is why every close during an active run
/// left the run to be marked `interrupted` by the NEXT boot's recovery. When
/// the TERM never lands (the kill binary itself failed to spawn) or the
/// gateway wedges past the grace window, the hard kill takes over — SQLite is
/// WAL-crash-safe and boot recovery finalizes the rows.
fn terminate_gateway_child(process: &mut Child) {
    if kill_process(process.id()) {
        // Poll the child HANDLE, not the PID: an exited-but-unreaped child is
        // a zombie, and `is_pid_running` (kill(pid, 0)) answers true for a
        // zombie until it's reaped — only `try_wait` observes (and performs)
        // the reap.
        let deadline = std::time::Instant::now() + GATEWAY_DRAIN_GRACE;
        while std::time::Instant::now() < deadline {
            match process.try_wait() {
                Ok(Some(_status)) => return, // graceful exit confirmed + reaped
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(error) => {
                    crate::diagnostics::shell_log(&format!("gateway wait failed: {error}"));
                    break;
                }
            }
        }
    }
    // TERM never landed (the kill binary itself failed to spawn) or the
    // gateway wedged past the grace window — SIGKILL. SQLite is WAL-crash-safe
    // and startup recovery finalizes interrupted runs, so a forced gateway is
    // still safe; it just leaves the finalization to next boot.
    if let Err(error) = process.kill() {
        crate::diagnostics::shell_log(&format!("gateway kill failed: {error}"));
    }
    if let Err(error) = process.wait() {
        crate::diagnostics::shell_log(&format!("gateway wait failed: {error}"));
    }
}

/// Force-kill a process that survived SIGTERM's grace window. The gateway is
/// safe to hard-kill: SQLite (WAL) is crash-safe and startup recovery
/// finalizes interrupted runs.
pub(crate) fn kill_process_force(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .arg("-9")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        kill_process(pid)
    }
}

/// The pid of the process LISTENING on `port` — the process that must die for
/// the port to free. Ground truth for replacement targeting (a PID file can
/// be stale or reused); `None` when the owner can't be resolved, in which
/// case callers fall back to the PID file or surface a manual-fix error.
pub(crate) fn listener_pid(port: u16) -> Option<u32> {
    #[cfg(unix)]
    {
        let output = std::process::Command::new("lsof")
            .args(["-ti", &format!("tcp:{port}"), "-sTCP:LISTEN"])
            .stdout(std::process::Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        parse_lsof_pid(&String::from_utf8_lossy(&output.stdout))
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("netstat")
            .args(["-ano", "-p", "tcp"])
            .stdout(std::process::Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        parse_netstat_pid(&String::from_utf8_lossy(&output.stdout), port)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = port;
        None
    }
}

/// First parseable pid from `lsof -ti` output (one pid per line). The parser
/// is compiled for tests on every platform; only the unix lookup calls it.
#[cfg(any(unix, test))]
fn parse_lsof_pid(output: &str) -> Option<u32> {
    output
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .find(|pid| *pid > 1)
}

/// The owning pid from `netstat -ano` output: the LISTENING row whose local
/// address ends in `:port` (last column is the pid).
#[cfg(windows)]
fn parse_netstat_pid(output: &str, port: u16) -> Option<u32> {
    let suffix = format!(":{port}");
    output.lines().find_map(|line| {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() >= 5 && columns.contains(&"LISTENING") && columns[1].ends_with(&suffix) {
            columns[4].trim().parse::<u32>().ok().filter(|pid| *pid > 1)
        } else {
            None
        }
    })
}

/// Poll until the pid is gone or `deadline` elapses (100ms cadence). Bounded
/// by the caller — the caller escalates or surfaces an error on timeout.
fn wait_for_process_exit(pid: u32, deadline: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < deadline {
        if !is_pid_running(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    !is_pid_running(pid)
}

/// Poll until nothing answers an HTTP probe on `host:port` (the listener is
/// really gone — a freed socket can linger briefly in TIME_WAIT) or the
/// deadline elapses. Returns whether the port ended up free.
fn wait_for_port_free(host: &str, port: u16, deadline: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < deadline {
        if !gateway_available(host, port) {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    !gateway_available(host, port)
}

/// Hand the frontend the token it should present to the gateway: the
/// config's explicit token, or the per-boot generated one the gateway
/// published next to the config. Empty string when neither exists yet —
/// requests then fail with a descriptive auth error instead of silently
/// using a hardcoded default.
#[tauri::command]
pub(crate) fn gateway_auth_token(manager: State<'_, GatewayManager>) -> String {
    // Client mode presents the PAIRED token — the local config's token opens
    // this Mac's gateway, not the mini's.
    if let Some(token) = client_mode::read_remote_token(&manager.config_dir) {
        return token;
    }
    manager.effective_gateway_token().unwrap_or_default()
}

/// Mint a gateway auth token: 32 OS-random bytes hex-encoded (256 bits, the
/// same shape the gateway's own generator produces).
pub(crate) fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS RNG unavailable — cannot mint gateway token");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How long the shell-minted master token stays in service. A token file older
/// than this is replaced at the next launch — never mid-run, because rotating
/// under a live agent turn would mean restarting the gateway under it.
pub(crate) const MASTER_TOKEN_MAX_AGE: std::time::Duration =
    std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// Whether a minted token file is old enough to replace. An unreadable mtime (or
/// one in the future, which is clock skew) reads as fresh: rotation is a
/// hardening measure, and a missing timestamp is not evidence of age.
pub(crate) fn token_needs_rotation(
    mtime: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
    max_age: std::time::Duration,
) -> bool {
    mtime.is_some_and(|at| now.duration_since(at).is_ok_and(|age| age >= max_age))
}

/// The token handed to the next spawned gateway: the existing `gateway-token`
/// file when one is present and still inside its lifetime, else a freshly minted
/// one (persisted to that file). Stable across app runs — a phone paired via the
/// QR flow must keep working after the desktop app restarts, which a per-run
/// rotation would break — but not forever: past [`MASTER_TOKEN_MAX_AGE`] the
/// next launch mints a replacement, so a leaked master token retires without an
/// operator action. Respawns within a run reuse it (the webview's token never
/// goes stale mid-run).
pub(crate) fn load_or_mint_gateway_token(config_dir: &std::path::Path) -> String {
    let path = config_dir.join("gateway-token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        // Reuse only a well-formed token (64 hex chars): a corrupt or
        // truncated file must not pin a broken secret.
        let well_formed = trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit());
        let mtime = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| meta.modified().ok());
        if well_formed
            && !token_needs_rotation(mtime, std::time::SystemTime::now(), MASTER_TOKEN_MAX_AGE)
        {
            return trimmed.to_string();
        }
    }
    let token = generate_session_token();
    let _ = std::fs::write(&path, &token);
    token
}

/// Confirm something is listening on `host:port` AND it looks like the OxMark
/// gateway. A bare TCP accept is not enough: another process (an orphaned
/// previous gateway, a different user's process, or unrelated software) could
/// be squatting on 18789. We issue a minimal HTTP request to the gateway's
/// `/health` endpoint and accept it only if it answers with an HTTP/1.x 2xx.
pub(crate) fn gateway_available(host: &str, port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect((host, port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let request =
        format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            // Accept either HTTP/1.0 or HTTP/1.1 with a 2xx status. Anything
            // else (a different protocol banner, a 4xx/5xx, garbage) means the
            // listener is not our gateway.
            head.starts_with("HTTP/1.1 2") || head.starts_with("HTTP/1.0 2")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_manager(dir: &std::path::Path) -> GatewayManager {
        GatewayManager {
            binary: std::path::PathBuf::from("/nonexistent/oxagent"),
            config_dir: dir.to_path_buf(),
            port: 18789,
            child: Arc::new(Mutex::new(None)),
            stderr: Arc::new(Mutex::new(String::new())),
            supervisor: Arc::new(Mutex::new(())),
            ready: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(false.into()),
            spawn_breaker: Arc::new(Mutex::new(SpawnBreaker::default())),
            http: build_http_client().unwrap(),
            stream_http: build_stream_http_client().unwrap(),
            remote: Arc::new(Mutex::new(None)),
        }
    }

    #[test]
    fn ready_flag_short_circuits_ensure_available_and_invalidates() {
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        // A port with nothing listening: the full supervision path must fail
        // (the test binary path does not exist), which is what makes the
        // fast-path Ok below provable as "no probing happened".
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };

        // Fast path: readiness mark + a live supervised child answer Ok with
        // nothing listening on the port.
        let sleeper = std::process::Command::new("sleep")
            .arg("30")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        *manager.child.lock().unwrap() = Some(sleeper);
        manager.ready.store(true, Ordering::SeqCst);
        assert!(manager.ensure_available("127.0.0.1", port).is_ok());

        // A refused connection drops the mark. With the child reaped, the
        // next call takes the full path and fails fast at the spawn of the
        // nonexistent binary (a live child would be polled for 30s instead).
        manager.note_gateway_unreachable();
        assert!(!manager.ready.load(Ordering::SeqCst));
        let mut child = manager.child.lock().unwrap().take().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(manager.ensure_available("127.0.0.1", port).is_err());

        // stop() also clears the mark so a torn-down app serves no fast Oks.
        manager.ready.store(true, Ordering::SeqCst);
        manager.stop();
        assert!(!manager.ready.load(Ordering::SeqCst));
    }

    #[test]
    fn lsof_pid_parses_first_valid_line() {
        assert_eq!(parse_lsof_pid("41233\n"), Some(41_233));
        assert_eq!(parse_lsof_pid("not-a-pid\n41233\n51900\n"), Some(41_233));
        // PID 1 and garbage never target init.
        assert_eq!(parse_lsof_pid("1\n"), None);
        assert_eq!(parse_lsof_pid(""), None);
    }

    #[cfg(windows)]
    #[test]
    fn netstat_pid_targets_the_listening_row_for_the_port() {
        let output = "\
  Proto  Local Address          Foreign Address        State           PID\n\
  TCP    127.0.0.1:18789        0.0.0.0:0              LISTENING       41233\n\
  TCP    127.0.0.1:18789        127.0.0.1:55555        ESTABLISHED     41233\n";
        assert_eq!(parse_netstat_pid(output, 18789), Some(41_233));
        // A different port's LISTENING row must not match.
        assert_eq!(parse_netstat_pid(output, 9999), None);
    }

    #[test]
    fn identity_matches_requires_version_and_build_id() {
        let ours = serde_json::json!({
            "version": GatewayManager::EXPECTED_VERSION,
            "build": GatewayManager::EXPECTED_BUILD_ID,
        });
        assert!(GatewayManager::identity_matches(&ours));
        // Same version, different build id — the stale-binary shape the
        // build id exists to catch.
        let stale_build = serde_json::json!({
            "version": GatewayManager::EXPECTED_VERSION,
            "build": "000000000000",
        });
        assert!(!GatewayManager::identity_matches(&stale_build));
        // A pre-build-identity binary reports no build field at all.
        let legacy = serde_json::json!({ "version": GatewayManager::EXPECTED_VERSION });
        assert!(!GatewayManager::identity_matches(&legacy));
        // Wrong version — the pre-existing stale shape.
        let old_version = serde_json::json!({
            "version": "0.0.1",
            "build": GatewayManager::EXPECTED_BUILD_ID,
        });
        assert!(!GatewayManager::identity_matches(&old_version));
    }

    #[test]
    fn supervised_child_running_tracks_a_live_child_only() {
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        assert!(!manager.supervised_child_running());

        let sleeper = std::process::Command::new("sleep")
            .arg("30")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        *manager.child.lock().unwrap() = Some(sleeper);
        assert!(manager.supervised_child_running());

        // A reaped child reads as not-running (try_wait Some).
        let mut child = manager.child.lock().unwrap().take().unwrap();
        let _ = std::process::Command::new("kill")
            .arg("-9")
            .arg(child.id().to_string())
            .status();
        let _ = child.wait();
        *manager.child.lock().unwrap() = Some(child);
        assert!(!manager.supervised_child_running());
    }

    #[test]
    fn pid_file_alive_pid_skips_dead_and_self() {
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        // No pid file.
        assert_eq!(manager.pid_file_alive_pid(), None);
        // Dead pid: not alive (999_999 virtually cannot exist).
        std::fs::write(dir.path().join("gateway.pid"), "999999").unwrap();
        assert_eq!(manager.pid_file_alive_pid(), None);
        // Our own pid: refused regardless of liveness.
        std::fs::write(
            dir.path().join("gateway.pid"),
            std::process::id().to_string(),
        )
        .unwrap();
        assert_eq!(manager.pid_file_alive_pid(), None);
    }

    /// `wait_for_port_free` must distinguish a live HTTP-speaking listener
    /// from a freed port — the property the replacement flow depends on to
    /// know the old gateway is really gone before spawning a new one.
    #[test]
    fn wait_for_port_free_tracks_a_live_http_listener() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&serving);
        let server = thread::spawn(move || {
            while flag.load(Ordering::SeqCst) {
                let Ok((mut conn, _)) = listener.accept() else {
                    break;
                };
                // Drain the request before answering. Windows resets a socket
                // closed with unread received data, and that reset discards the
                // response the probe is waiting on — which would read as "port
                // free" while this listener is live.
                let mut request = [0u8; 512];
                let _ = conn.read(&mut request);
                let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n");
                let _ = conn.flush();
            }
        });
        // Held: the bounded wait times out and reports not-free.
        assert!(!wait_for_port_free(
            "127.0.0.1",
            port,
            Duration::from_millis(400)
        ));
        // Released: reports free promptly.
        serving.store(false, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", port)); // wake the accept loop
        server.join().unwrap();
        assert!(wait_for_port_free(
            "127.0.0.1",
            port,
            Duration::from_secs(2)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn terminate_gateway_child_stops_a_live_child() {
        // The app-exit stop sequence: TERM lands, the bounded wait observes
        // the exit, and the child is reaped without the force path. A real
        // `sleep` child stands in for the gateway (it responds to SIGTERM the
        // same way for this purpose: dies).
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let started = std::time::Instant::now();
        terminate_gateway_child(&mut child);
        assert!(
            started.elapsed() < GATEWAY_DRAIN_GRACE,
            "a responding child must exit well inside the grace window"
        );
        assert!(!is_pid_running(child.id()));
    }

    #[cfg(unix)]
    #[test]
    fn terminate_gateway_child_is_tolerant_of_an_already_dead_child() {
        // A child that exited between spawn and stop must not wedge the
        // sequence: the wait observes the exit (or the kill no-ops) and the
        // reap returns.
        let mut child = Command::new("sleep").arg("0").spawn().expect("spawn sleep");
        child.wait().expect("short sleep exits");
        terminate_gateway_child(&mut child);
    }

    #[cfg(unix)]
    #[test]
    fn recycle_unresponsive_child_terminates_and_clears_the_handle() {
        // The gateway watch's recycle step: a live child is terminated, its
        // handle cleared (so the follow-up spawn is not blocked), and a
        // second pass with no child held is a no-op returning false.
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        let sleeper = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let pid = sleeper.id();
        *manager.child.lock().unwrap() = Some(sleeper);
        assert_eq!(manager.supervised_child_pid(), Some(pid));
        assert!(manager.recycle_unresponsive_child());
        assert!(!is_pid_running(pid), "the wedged child stand-in must die");
        assert!(manager.child.lock().unwrap().is_none());
        assert!(!manager.recycle_unresponsive_child());
        // With the handle cleared (and nothing re-spawned), no pid is named.
        assert_eq!(manager.supervised_child_pid(), None);
    }

    #[test]
    fn spawn_breaker_trips_after_three_failures_inside_the_window() {
        let mut breaker = SpawnBreaker::default();
        assert_eq!(breaker.blocked_for(), None);
        breaker.record_failure();
        breaker.record_failure();
        assert_eq!(breaker.blocked_for(), None, "two failures stay closed");
        breaker.record_failure();
        let remaining = breaker
            .blocked_for()
            .expect("three failures inside the window trip the breaker");
        assert!(remaining <= SPAWN_BREAKER_COOLDOWN);
        // Inside the cooldown it stays open; the refusal names the wait.
        assert!(breaker.blocked_for().is_some());
        breaker.reset();
        assert_eq!(breaker.blocked_for(), None, "reset clears an open breaker");
    }

    #[test]
    fn spawn_breaker_ignores_failures_outside_the_window() {
        let mut breaker = SpawnBreaker::default();
        let old = std::time::Instant::now() - (SPAWN_BREAKER_WINDOW + Duration::from_secs(5));
        breaker.record_failure_at(old);
        breaker.record_failure_at(old);
        // A third failure, but the two before it have aged out of the window:
        // the breaker must stay closed instead of tripping on stale evidence.
        breaker.record_failure();
        assert_eq!(breaker.blocked_for(), None);
        assert_eq!(breaker.failed_at.len(), 1);
    }

    #[test]
    fn spawn_breaker_cooldown_expires_into_a_closed_breaker() {
        let mut breaker = SpawnBreaker::default();
        let past = std::time::Instant::now() - (SPAWN_BREAKER_COOLDOWN + Duration::from_secs(1));
        breaker.open_until = Some(past);
        assert_eq!(
            breaker.blocked_for(),
            None,
            "an expired cooldown clears itself and reads closed"
        );
        assert!(breaker.open_until.is_none());
    }

    #[test]
    fn breaker_refusal_message_names_the_condition_and_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        assert_eq!(manager.breaker_refusal(), None);
        {
            let mut breaker = manager.spawn_breaker.lock().unwrap();
            breaker.open_until = Some(std::time::Instant::now() + SPAWN_BREAKER_COOLDOWN);
        }
        let message = manager
            .breaker_refusal()
            .expect("an open breaker produces the refusal");
        assert!(message.contains("keeps failing to start"), "{message}");
        assert!(message.contains("gateway.log"), "{message}");
    }

    #[test]
    fn repeated_spawn_failures_trip_the_breaker_across_calls() {
        // With the binary missing, every ensure_available records two failed
        // spawn attempts. Two calls accumulate three failures — the third
        // call must meet the breaker's refusal instead of respawning.
        let dir = tempfile::tempdir().unwrap();
        let manager = test_manager(dir.path());
        assert!(manager.ensure_available("127.0.0.1", 1).is_err());
        assert!(manager.ensure_available("127.0.0.1", 1).is_err());
        let third = manager.ensure_available("127.0.0.1", 1).unwrap_err();
        assert!(
            third.contains("keeps failing to start"),
            "the third call must be refused by the breaker: {third}"
        );
    }

    /// Rotation is bounded in time but never surprising: a token inside its
    /// lifetime is kept (a paired phone keeps working), one past it is replaced,
    /// and an unreadable or future mtime reads as fresh rather than rotating on
    /// bad evidence.
    #[test]
    fn a_stale_master_token_is_replaced_and_a_fresh_one_is_kept() {
        use std::time::{Duration, SystemTime};

        let now = SystemTime::now();
        let month = Duration::from_secs(30 * 24 * 60 * 60);
        assert!(!token_needs_rotation(Some(now), now, month));
        assert!(!token_needs_rotation(
            Some(now - Duration::from_secs(60)),
            now,
            month
        ));
        assert!(token_needs_rotation(Some(now - month), now, month));
        assert!(token_needs_rotation(
            Some(now - month - Duration::from_secs(1)),
            now,
            month
        ));
        assert!(!token_needs_rotation(None, now, month));
        assert!(!token_needs_rotation(
            Some(now + Duration::from_secs(60)),
            now,
            month
        ));
    }
}
