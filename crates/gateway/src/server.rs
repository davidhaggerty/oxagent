//! Gateway server - starts and runs the WebSocket + REST server.

use std::future::IntoFuture as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};

use crate::{build_rest_router, build_router, TransportState};
use axum::Router;
// (`build_router` mounts the open /health liveness probe.)
#[cfg(test)]
use runtime::agent::AgentPool;
#[cfg(test)]
use runtime::memory::Memory;
use shared::error::{Error, Result};
use tower_http::{compression::CompressionLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};

/// Upper bound on inbound HTTP request bodies (16 MiB). Generous enough for
/// large chat completions and session message payloads while still rejecting
/// unbounded uploads that could pin the memory lock.
const REQUEST_BODY_LIMIT_BYTES: usize = 16 * 1024 * 1024;

/// Assemble the served app: the protected REST router over the open base
/// router, wrapped in the cross-cutting layers — trace, compression, the
/// request-body cap, and (outermost, so it sees every request first) the
/// Host wall. The HTTP test suite drives this same assembly, so a
/// middleware change is exercised by every request-level test.
pub(crate) fn build_app(
    rest_router: Router,
    base_router: Router,
    state: &TransportState,
) -> Router {
    rest_router
        .merge(base_router)
        .layer(TraceLayer::new_for_http())
        .layer(CompressionLayer::new())
        .layer(RequestBodyLimitLayer::new(REQUEST_BODY_LIMIT_BYTES))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::host_pin::pin_host,
        ))
}

/// How long in-flight connections may hold the shutdown open after the
/// signal (G8). The desktop shell SIGKILLs a SIGTERMed gateway ~8 s after the
/// signal (`GATEWAY_DRAIN_GRACE` in the shell's manager.rs), so the gateway's
/// whole exit path — this cap, the runtime drains, the shutdown finalization
/// — must land inside that window. The dominant wedge was SSE connections
/// from clients that never saw the quit (paired browsers, phones): axum's
/// graceful shutdown waits for them indefinitely, the kill landed first, and
/// the finalization never ran.
const SHUTDOWN_CONNECTION_DRAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Start the gateway server with both WebSocket and REST API.
///
/// `parent_pid` opts into the parent watchdog: when the named process
/// disappears (launcher force-quit/crash — paths where the launcher's own
/// cleanup never runs), the gateway runs its graceful shutdown instead of
/// being orphaned. `None` keeps the gateway launcher-agnostic.
pub async fn serve(
    config: Arc<config::Config>,
    config_path: PathBuf,
    parent_pid: Option<u32>,
) -> Result<()> {
    serve_inner(config, config_path, parent_pid, None).await
}

/// Start from an exact config document selected by the gateway boot loader.
pub async fn serve_boot(boot: config::GatewayBootConfig, parent_pid: Option<u32>) -> Result<()> {
    let snapshot = if boot.recovered {
        warn!(path = %boot.path.display(), "Starting with last-known-good config; the rejected file was preserved");
        None
    } else {
        Some(boot.bytes)
    };
    serve_inner(Arc::new(boot.config), boot.path, parent_pid, snapshot).await
}

async fn serve_inner(
    config: Arc<config::Config>,
    config_path: PathBuf,
    parent_pid: Option<u32>,
    snapshot: Option<Vec<u8>>,
) -> Result<()> {
    // Raise the soft fd limit to the hard limit before any listener or pool
    // exists — a long-lived gateway under autonomous goal loops lives and
    // dies by its descriptor budget, and boot is the one moment the raise is
    // free. Best-effort: a refused raise logs and carries on. The baseline
    // reading doubles as the anchor for per-run fd telemetry.
    match shared::fd::raise_nofile_to_hard() {
        Some((before, after)) => {
            tracing::info!(
                target: "gateway.boot",
                soft_before = before,
                soft_after = after,
                "file-descriptor soft limit raised to the hard limit"
            );
        }
        None => {
            tracing::warn!(
                target: "gateway.boot",
                "could not raise the file-descriptor soft limit (continuing with the inherited limit)"
            );
        }
    }
    if let Some(pressure) = shared::fd::fd_pressure() {
        tracing::info!(
            target: "gateway.boot",
            open = pressure.open,
            soft = pressure.soft,
            hard = pressure.hard,
            "file-descriptor baseline"
        );
    }

    let memory_path = config.resolved_memory_path();
    if let Some(parent) = memory_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Write our PID to <config_dir>/gateway.pid so any launcher (CLI, Tauri
    // shell, or a future one) can find and stop us. This is the single source
    // of truth — the gateway owns its own lifecycle identity, not the launcher.
    // Best-effort: a read-only config dir doesn't break startup.
    write_pid_file(&config_path);
    // Stash the PID path for shutdown cleanup — config_path is moved into
    // TransportState below, so we can't borrow it again after that point.
    let pid_path = pid_file_path(&config_path);

    // Resolve the process's auth identity before the transport state is
    // built: the config's explicit token when set, then the spawner's env
    // handoff (`OXAGENT_GATEWAY_TOKEN` — the desktop shell mints one token per
    // app run so gateway respawns within a run never rotate the secret out
    // from under connected clients), otherwise a freshly generated one. The
    // resolved value is pinned for this boot only — it never enters `Config`,
    // so a settings reload (which persists the generation's config back to
    // TOML) can't write the secret into the config file or swap auth
    // mid-flight.
    let explicit_from_config = config
        .gateway
        .auth
        .token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty());
    let env_handoff = std::env::var("OXAGENT_GATEWAY_TOKEN").ok();
    let resolved = config::gateway_token::resolve_boot_token(
        config.gateway.auth.token.as_deref(),
        env_handoff.as_deref(),
    )
    .map(str::to_string);
    let generated_token = resolved
        .is_none()
        .then(config::gateway_token::generate_token);
    let boot_gateway_token = resolved.or_else(|| generated_token.clone());
    // Publish to the token file whenever the token did not come from the
    // config (generation or spawner handoff), so local clients resolve what
    // this process actually runs with.
    let publish_token = if explicit_from_config.is_none() {
        boot_gateway_token.clone()
    } else {
        None
    };

    let runtime = runtime::RuntimeBuilder::new((*config).clone())
        .await?
        .with_config_path(config_path.clone())
        .build()
        .await?;
    // REST and WebSocket adapters share one transport state and therefore one
    // runtime generation pointer, event bus, client registry, and caches.
    let state = TransportState::from_runtime(
        runtime.clone(),
        config_path.clone(),
        Vec::new(),
        None,
        boot_gateway_token,
    );
    // The runtime owns the typed event hub. This adapter is the only place
    // that translates those events back to the existing GatewayMessage wire
    // contract consumed by the SSE streams.
    let mut runtime_events = runtime.events().subscribe();
    let bridge_state = state.clone();
    let push_service = state.push.clone();
    tokio::spawn(async move {
        // Lagged is survivable and must not kill the bridge: this task is the
        // ONLY runtime→wire fan-out, so a `while let Ok` exit here (the ring
        // wrapping during a token-delta flood) would silently starve every
        // live SSE/WS subscriber until gateway restart — the "text just
        // Stops". Skipped events are gone (the persisted transcript
        // is the repair surface), but everything after still flows.
        loop {
            match runtime_events.recv().await {
                Ok(event) => {
                    // Web push: a run going terminal or parking on an
                    // approval pages subscribed phones. Spawned, never
                    // awaited here — a slow push service must not delay the
                    // wire fan-out (see crate::push::trigger_payload for the
                    // event→notification contract).
                    if let Some((payload, urgency)) = crate::push::trigger_payload(&event) {
                        let push = push_service.clone();
                        tokio::spawn(async move {
                            push.notify_all(&payload, urgency).await;
                        });
                    }
                    if let Some(message) = crate::mapping::map_event_to_wire(&event) {
                        // Publish the payload pre-serialized: the bus is
                        // fan-out, and every subscriber would otherwise
                        // re-serialize the same event (see event_bus).
                        bridge_state.publish_bus(message);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "runtime event bridge lagged; skipped events are lost, stream continues"
                    );
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    // Drain-driven sessions never pass through a user send (the four
    // send-path title triggers all live in process_message*), so a
    // goal-drain thread stayed "New Thread" forever. Watch run terminals:
    // when a chat/auto run ends on a session, offer the same placeholder-
    // gated, operator-rename-protected title generation the send paths use.
    // All the gating lives inside generate_session_title — a titled session
    // costs one metadata read here and nothing more.
    {
        use shared::events::RuntimeEventPayload;
        let mut title_events = runtime.events().subscribe();
        let title_runtime = runtime.clone();
        tokio::spawn(async move {
            loop {
                match title_events.recv().await {
                    Ok(event) => {
                        // The event is Arc-shared — borrow through it instead
                        // of moving fields out.
                        let RuntimeEventPayload::RunTerminal(terminal) = &event.payload else {
                            continue;
                        };
                        // Swarm/consult/benchmark children own separate
                        // sessions or none; only conversation runs title
                        // their session.
                        if !matches!(terminal.kind.as_str(), "chat" | "auto") {
                            continue;
                        }
                        let Some(session_id) = event.session_id.clone() else {
                            continue;
                        };
                        let selected_agent = crate::http::session_title::pinned_agent_for_session(
                            &title_runtime,
                            &session_id,
                        )
                        .await;
                        crate::http::session_title::spawn_title_generation(
                            &title_runtime,
                            session_id,
                            selected_agent,
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
    // The terminal trigger alone leaves a thread reading "New Thread · HH:MM"
    // for the whole of a long run. Offer a title at the run's FIRST tool call
    // too — the earliest point the transcript holds an exchange worth naming
    // (see session_title::is_early_title_signal for why not RunStarted).
    //
    // One offer per run: the title lands within a second of the first tool
    // call, and a long run emits hundreds of these. The ledger is released
    // when the run goes terminal, which the same stream delivers.
    {
        use shared::events::RuntimeEventPayload;
        let mut early_title_events = runtime.events().subscribe();
        let early_title_runtime = runtime.clone();
        tokio::spawn(async move {
            let mut offered: std::collections::HashSet<String> = std::collections::HashSet::new();
            loop {
                let event = match early_title_events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if let RuntimeEventPayload::RunTerminal(_) = &event.payload {
                    if let Some(run_id) = event.run_id.as_ref() {
                        offered.remove(run_id);
                    }
                    continue;
                }
                let RuntimeEventPayload::AgentActivity(activity) = &event.payload else {
                    continue;
                };
                if !crate::http::session_title::is_early_title_signal(&activity.activity) {
                    continue;
                }
                let (Some(run_id), Some(session_id)) =
                    (event.run_id.clone(), event.session_id.clone())
                else {
                    continue;
                };
                // The activity envelope carries no run kind, so the
                // supervisor's live snapshot for the session is the authority.
                let Some(snapshot) = early_title_runtime
                    .runs()
                    .session_active_snapshot(&session_id)
                    .await
                else {
                    continue;
                };
                if !crate::http::session_title::run_titles_its_session(&snapshot) {
                    continue;
                }
                if !offered.insert(run_id) {
                    continue;
                }
                let selected_agent = crate::http::session_title::pinned_agent_for_session(
                    &early_title_runtime,
                    &session_id,
                )
                .await;
                crate::http::session_title::spawn_title_generation(
                    &early_title_runtime,
                    session_id,
                    selected_agent,
                );
            }
        });
    }
    // Every trigger above is an event with no retry behind it, so a thread
    // whose title never landed keeps its placeholder until the operator sends
    // on it again. The sweep reconciles that on a tick — it is what makes a
    // name deterministic rather than contingent on which event happened to
    // arrive. See session_title::spawn_title_sweep.
    crate::http::session_title::spawn_title_sweep(&runtime);
    // A template is code, not a row: without this pass a profile that already
    // has any definition never learns about suites shipped by a later binary.
    // Existing rows and deleted templates are left alone (see the installer).
    match runtime::install_shipped_benchmarks(runtime.store()).await {
        Ok(report) if !report.installed.is_empty() => {
            info!(
                templates = ?report.installed,
                "Installed shipped benchmark templates"
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "Could not install shipped benchmark templates");
        }
    }
    match runtime.recover_startup().await {
        Ok(report) => {
            if report.benchmark_runs > 0 {
                info!(
                    count = report.benchmark_runs,
                    "Re-queued interrupted benchmark runs"
                );
            }
            if report.swarm_worktrees > 0 {
                info!(
                    count = report.swarm_worktrees,
                    "Pruned orphaned swarm worktrees on startup"
                );
            }
            if report.swarm_runs > 0 {
                info!(count = report.swarm_runs, "Marked interrupted swarm runs");
            }
            if report.router_runs > 0 {
                info!(count = report.router_runs, "Marked interrupted router runs");
            }
            if report.agent_runs > 0 {
                info!(
                    count = report.agent_runs,
                    "Finalized interrupted agent runs"
                );
            }
            if report.worker_states > 0 {
                info!(
                    count = report.worker_states,
                    "Reset interrupted session workers"
                );
            }
            if report.cache_token_repairs > 0 {
                info!(
                    count = report.cache_token_repairs,
                    "Repaired under-reported cache-hit totals from usage events"
                );
            }
            if report.orphaned_approvals > 0 {
                info!(
                    count = report.orphaned_approvals,
                    "Finalized approval rows stranded pending by a restart"
                );
            }
        }
        Err(error) => error!(%error, "Failed to recover runtime state on startup"),
    }
    let _runtime_guard = runtime.start(runtime::RuntimeMode::Gateway).await?;
    // Followup recovery: mid-run followups queued before a restart (the
    // waiter task is process-local) are drained now that startup recovery has
    // cleared interrupted runs — with no active run, each waiter drains its
    // session's queued followups immediately.
    let drained = crate::http::messaging::spawn_followup_drain(&state).await;
    if drained > 0 {
        info!(count = drained, "Draining followups queued before restart");
    }
    // Queue liveness backstop: the drain above runs once, so a message stranded
    // *after* boot (its launch died of a provider flake, its waiter task was
    // lost) would otherwise never be retried. The sweep re-checks every session
    // holding queued operator input.
    crate::http::messaging::spawn_inbox_sweep(state.clone());
    // The benchmark worker drains the queued-run queue: any run created via the
    // REST API (or re-queued after a crash) is picked up here and executed
    // through the service layer, behind the BenchmarkAgentInvoker seam.
    let rest_router = build_rest_router(state.clone());

    // Combine routers, then apply cross-cutting layers via `build_app` —
    // the same assembly the HTTP test suite drives, so a middleware change
    // is exercised by every existing request-level test.
    let app = build_app(rest_router, build_router(state.clone()), &state);

    let ip = config.gateway.bind.parse().map_err(|e| {
        Error::Gateway(format!(
            "Invalid bind address '{}': {}",
            config.gateway.bind, e
        ))
    })?;
    // With `[gateway] tls` configured the network-facing surface is HTTPS only:
    // the plain listener stays on loopback for the shell's health probe and IPC
    // proxy, so a peer on the network can never read this app in cleartext —
    // not even while broadcasting.
    let plain_ip: std::net::IpAddr = if config.gateway.tls.is_some() {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        ip
    };
    if let Some(warning) = config::plaintext_bind_warning(&config.gateway) {
        tracing::warn!("{warning}");
    }
    let addr = SocketAddr::new(plain_ip, config.gateway.port);
    debug!(addr = %addr, "Binding to address");

    let listener = bind_listener(addr).await?;
    info!(addr = %addr, "Gateway server listening (REST + WebSocket)");

    // Publish the token only after the bind succeeded: the file is the
    // handoff local clients use, and a boot that lost the port race to a
    // squatter must not clobber the running gateway's token. Fail loud — a
    // gateway whose token cannot be published is unreachable by every local
    // client (the desktop shell resolves its token from this file).
    if let Some(token) = &publish_token {
        config::gateway_token::write_token_file(&config_path, token).map_err(|error| {
            Error::Gateway(format!(
                "failed to publish gateway auth token to {}: {error} — \
                 fix the directory or set an explicit [gateway.auth] token",
                config::gateway_token::token_file_path(&config_path).display()
            ))
        })?;
        info!(
            path = %config::gateway_token::token_file_path(&config_path).display(),
            "Published gateway auth token (generated or spawner handoff)"
        );
    }

    // `[gateway] bonjour` is retired: no mDNS service is registered, because
    // multicast told every device on the network that this machine runs a
    // gateway. The key still parses so existing configs load, and an operator
    // who set it is told what replaced it.
    if config.gateway.bonjour {
        warn!(
            "[gateway] bonjour is retired — the gateway no longer advertises over mDNS; \
             pair with the QR link, a claim code, or a typed address"
        );
    }

    // Graceful shutdown on SIGINT (Ctrl+C) or SIGTERM (what `gateway stop`
    // sends). Catching SIGTERM lets the PID file get cleaned up on an explicit
    // stop rather than only on Ctrl+C. On non-Unix the ctrl_c handler covers
    // the common case. The parent watchdog is a third trigger: it covers the
    // launcher death paths (desktop force-quit/crash) where nobody ever sends
    // us a signal. Inert (never resolves) when no parent was named.
    //
    // The watcher runs as its own task and fires two channels: `shutdown_tx`
    // tells axum to begin its graceful drain, `drain_tx` starts our
    // connection-drain clock (below). Splitting the two is what bounds the
    // drain: axum's graceful shutdown resolves only when every connection
    // closes, and an SSE client that never saw the quit (a paired browser, a
    // phone on the LAN) holds the serve future open indefinitely — the
    // desktop shell SIGKILLs ~8 s after SIGTERM, so everything the gateway
    // must do on its way out (the run drains, the shutdown finalization)
    // never ran, and the next boot's orphan sweep reported "Run interrupted
    // by shutdown". The clock starting at the signal (not at process start)
    // is why the watcher can't just live inside `with_graceful_shutdown`:
    // that future is only polled as part of the serve future we're trying to
    // race against.
    let parent_gone = crate::parent_watch::spawn_parent_watch(parent_pid);
    let parent_gone = async move {
        match parent_gone {
            Some(receiver) => {
                let _ = receiver.await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (drain_tx, drain_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
                _ = parent_gone => {}
            }
        }
        #[cfg(not(unix))]
        {
            let ctrl_c = async {
                if let Err(error) = tokio::signal::ctrl_c().await {
                    error!(%error, "Failed to install Ctrl+C handler");
                }
            };
            tokio::select! {
                _ = ctrl_c => {}
                _ = parent_gone => {}
            }
        }
        info!("Shutdown signal received, draining connections…");
        let _ = shutdown_tx.send(());
        let _ = drain_tx.send(());
    });

    // `[gateway] tls` adds a SECOND listener on its own port: the plain one
    // keeps serving the local clients (the shell's health probe and its IPC
    // proxy dial loopback over plain HTTP, and one port cannot speak both
    // protocols), while phones pair against the HTTPS port. A pair that cannot
    // be loaded fails the boot — a gateway told to serve TLS must not quietly
    // fall back to plain HTTP.
    let (tls_config, tls_listener) = match &config.gateway.tls {
        Some(tls) => {
            let port = tls.port.unwrap_or(config.gateway.port.saturating_add(1));
            let tls_addr = SocketAddr::new(ip, port);
            let tls_config = load_tls(tls).await?;
            let tls_listener = bind_listener(tls_addr).await?;
            info!(addr = %tls_addr, "Gateway HTTPS listener up");
            (Some(tls_config), Some(tls_listener))
        }
        None => (None, None),
    };
    if let Some(bytes) = snapshot {
        runtime.record_boot_config(bytes);
    }
    crate::config_watch::spawn_config_watch(runtime.clone(), config_path.clone());
    // Both listeners stop on the same signal. A watch channel carries it rather
    // than the oneshot: a notification fired before a listener registered its
    // waiter would be lost, while a watch keeps the value.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _ = shutdown_rx.await;
        let _ = stop_tx.send(true);
    });
    // Connect info carries each connection's peer address, which the auth gate
    // records as pairing activity — without it every request looks like it
    // came from nowhere and a paired phone is invisible to the desktop.
    let mut plain_stop = stop_rx.clone();
    let plain = axum::serve(
        listener,
        app.clone()
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = plain_stop.changed().await;
    })
    // `WithGracefulShutdown` implements `IntoFuture`, not `Future` — the
    // explicit conversion yields the underlying future so it can be raced
    // against the drain cap below.
    .into_future();
    // Both transports obey the same drain cap; only the listener differs, so
    // the serve future is boxed and the select below keeps one shape. TLS takes
    // its stop signal through a handle (a graceful close bounded by the same
    // cap) instead of a future.
    let mut serve: std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<()>> + Send>,
    > = match (tls_config, tls_listener) {
        (Some(tls_config), Some(tls_listener)) => {
            let handle = axum_server::Handle::new();
            let graceful = handle.clone();
            let mut tls_stop = stop_rx.clone();
            tokio::spawn(async move {
                let _ = tls_stop.changed().await;
                graceful.graceful_shutdown(Some(SHUTDOWN_CONNECTION_DRAIN));
            });
            let std_listener = tls_listener.into_std().map_err(|error| {
                Error::Gateway(format!("cannot take the bound HTTPS listener: {error}"))
            })?;
            let tls_service = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
            let tls_serve = axum_server::from_tcp_rustls(std_listener, tls_config)
                .handle(handle)
                .serve(tls_service);
            Box::pin(async move {
                tokio::select! {
                    result = plain => result,
                    result = tls_serve => result,
                }
            })
        }
        _ => Box::pin(plain),
    };
    // Race the serve future against the connection-drain cap: pending until
    // the shutdown signal lands (the serve future is polled concurrently —
    // the accept loop must run while healthy), then a deadline. If in-flight
    // connections (an SSE stream from a client that never saw the quit)
    // outlast the cap, serve is abandoned mid-drain and dropped at scope
    // exit — the run drain and finalization below are what the remaining
    // budget is for. A healthy gateway outlives this select: the cap arm
    // never resolves without a signal.
    let connection_drain_cap = async {
        let _ = drain_rx.await;
        tokio::time::sleep(SHUTDOWN_CONNECTION_DRAIN).await;
    };
    let serve_result = tokio::select! {
        result = &mut serve => result.map_err(|e| Error::Gateway(format!("Server error: {}", e))),
        _ = connection_drain_cap => {
            warn!(
                seconds = SHUTDOWN_CONNECTION_DRAIN.as_secs(),
                "Open connections (an SSE stream from a client that never saw the quit) \
                 outlasted the connection drain; closing them to reach the run drain"
            );
            Ok(())
        }
    };

    if let Err(error) = runtime.shutdown().await {
        error!(%error, "Runtime shutdown encountered active-run errors");
    }

    // Remove the PID file on shutdown so a stale entry doesn't outlive us.
    // Best-effort — if the remove fails (read-only dir, already gone) we don't
    // care; the next launcher's stale-PID check handles it.
    let _ = std::fs::remove_file(&pid_path);
    match serve_result {
        Ok(()) => {
            info!("Gateway stopped cleanly");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Build the TLS listener config from `[gateway] tls`, installing the crypto
/// provider first: axum-server's provider-less build leaves that choice to the
/// binary, and ring is what the rest of the gateway's crypto already uses.
///
/// The `ServerConfig` is assembled here rather than via `RustlsConfig::from_pem`
/// for ALPN: the gateway's protocol upgrades (WebSocket) do not exist over
/// HTTP/2, so the listener advertises HTTP/1.1 only — the same surface the
/// plain listener serves.
async fn load_tls(tls: &config::TlsConfig) -> Result<axum_server::tls_rustls::RustlsConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert_pem = std::fs::read(&tls.cert).map_err(|error| {
        Error::Gateway(format!(
            "cannot read [gateway] tls.cert {}: {error}",
            tls.cert.display()
        ))
    })?;
    let key_pem = std::fs::read(&tls.key).map_err(|error| {
        Error::Gateway(format!(
            "cannot read [gateway] tls.key {}: {error}",
            tls.key.display()
        ))
    })?;
    let certs = rustls_pemfile::certs(&mut cert_pem.as_slice())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| {
            Error::Gateway(format!(
                "[gateway] tls.cert {} is not a PEM certificate: {error}",
                tls.cert.display()
            ))
        })?;
    if certs.is_empty() {
        return Err(Error::Gateway(format!(
            "[gateway] tls.cert {} holds no certificate",
            tls.cert.display()
        )));
    }
    let key = rustls_pemfile::private_key(&mut key_pem.as_slice())
        .map_err(|error| {
            Error::Gateway(format!(
                "[gateway] tls.key {} is not a PEM private key: {error}",
                tls.key.display()
            ))
        })?
        .ok_or_else(|| {
            Error::Gateway(format!(
                "[gateway] tls.key {} holds no private key",
                tls.key.display()
            ))
        })?;
    let mut server = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| {
            Error::Gateway(format!("[gateway] tls cert and key do not match: {error}"))
        })?;
    server.alpn_protocols = vec![b"http/1.1".to_vec()];
    info!(cert = %tls.cert.display(), "Serving HTTPS (TLS, HTTP/1.1)");
    Ok(axum_server::tls_rustls::RustlsConfig::from_config(
        std::sync::Arc::new(server),
    ))
}

/// The PID file lives next to the config file (`<config_dir>/gateway.pid`),
/// matching the CLI's `gateway_lifecycle::pid_file_path`. Both the gateway and
/// the CLI agree on this location so `gateway stop` works regardless of which
/// launcher started the process.
fn pid_file_path(config_path: &std::path::Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or(config_path)
        .join("gateway.pid")
}

/// Write our own PID to the PID file at startup. Overwrites any stale entry
/// from a crashed predecessor. Best-effort — errors are logged but don't block
/// startup (a read-only config dir is unusual but shouldn't be fatal).
fn write_pid_file(config_path: &std::path::Path) {
    let path = pid_file_path(config_path);
    let pid = std::process::id();
    match std::fs::write(&path, pid.to_string()) {
        Ok(()) => debug!(pid, path = %path.display(), "Wrote gateway PID file"),
        Err(error) => warn!(
            error = %error,
            path = %path.display(),
            "Failed to write gateway PID file (lifecycle tracking degraded)"
        ),
    }
}

/// Remove the PID file on shutdown. Best-effort. (Test helper — the serve()
/// path inlines this since it has the pid_path already computed.)
#[cfg(test)]
fn remove_pid_file(config_path: &std::path::Path) {
    let path = pid_file_path(config_path);
    match std::fs::remove_file(&path) {
        Ok(()) => debug!(path = %path.display(), "Removed gateway PID file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            warn!(error = %error, path = %path.display(), "Failed to remove gateway PID file")
        }
    }
}

/// Bind the gateway's listener, refusing to boot when any other listener
/// already holds the port on an overlapping address.
///
/// A plain `TcpListener::bind` sets `SO_REUSEADDR`, and BSD/macOS accepts a
/// specific-IP bind (say 127.0.0.1) beside a foreign wildcard holder
/// (0.0.0.0) on the same port: no error, and the kernel then routes every
/// connection to the more-specific address — so the second gateway silently
/// steals the first's localhost traffic while authenticating against its own
/// different token (a drill gateway on 127.0.0.1:18789 leaves the
/// desktop app erroring "Invalid API key" while the operator's
/// gateway on 0.0.0.0:18789 keeps serving its in-process runs, none the
/// wiser). The strict probe below — a bind with reuse disabled — fails with
/// `AddrInUse` on that overlap on every platform, turning the silent steal
/// into a loud boot refusal. The probe socket is dropped before the real
/// bind; a squatter landing in that instant is still caught by the real
/// bind's own `AddrInUse`.
async fn bind_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    if let Err(error) = strict_bind_probe(addr) {
        return Err(map_addr_in_use(error, addr));
    }
    TcpListener::bind(addr)
        .await
        .map_err(|e| map_addr_in_use(e, addr))
}

/// One bind attempt with `SO_REUSEADDR` disabled, immediately dropped:
/// `Ok(())` means no listener holds an overlapping address on this port;
/// `AddrInUse` with a listener answering means one does (wildcard or
/// specific — either direction). Genuinely disjoint specific addresses (two
/// interface IPs, same port) still probe clean.
///
/// The refusal is for listeners only. A reuse-disabled bind also refuses a
/// port whose own closed connections still sit in TIME_WAIT — the state every
/// restart leaves behind, since the shutdown closes the live streams
/// server-side — and a TIME_WAIT socket accepts nothing and cannot steal
/// traffic. That state probes clean here so a restart can bind immediately;
/// the real bind takes the port with `SO_REUSEADDR`.
fn strict_bind_probe(addr: SocketAddr) -> std::io::Result<()> {
    match reuse_disabled_bind(addr) {
        // Winsock can allow an exclusive specific bind beside an existing
        // nonexclusive wildcard listener. Check the wildcard separately,
        // then confirm it actually answers on this IP. A listener confined
        // to another interface must not block this one.
        #[cfg(windows)]
        Ok(()) if !addr.ip().is_unspecified() && addr.port() != 0 => {
            let wildcard = match addr {
                SocketAddr::V4(_) => SocketAddr::from(([0; 4], addr.port())),
                SocketAddr::V6(_) => SocketAddr::from(([0; 8], addr.port())),
            };
            if reuse_disabled_bind(wildcard).is_err() && dial(addr) == Dial::Answered {
                return Err(std::io::ErrorKind::AddrInUse.into());
            }
            Ok(())
        }
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            if listener_answers(addr) {
                Err(error)
            } else {
                Ok(())
            }
        }
        Err(error) => Err(error),
    }
}

/// The overlap test proper: one bind with `SO_REUSEADDR` disabled, dropped
/// immediately. `AddrInUse` means some socket holds the port — a listener on
/// an overlapping address, or the kernel's TIME_WAIT bookkeeping for the
/// port's own closed connections.
/// `SO_EXCLUSIVEADDRUSE` (Winsock2.h `-5` on `SOL_SOCKET` `0xffff`): Windows
/// requests exclusive access, which also catches wildcard binds over
/// existing specific listeners.
#[cfg(windows)]
fn set_exclusive_address_use(socket: &socket2::Socket) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;

    #[link(name = "ws2_32")]
    extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
        fn WSAGetLastError() -> i32;
    }

    let exclusive: i32 = 1;
    // SAFETY: `socket` owns a valid live Winsock SOCKET; `exclusive` is a
    // 4-byte i32 valid for the duration of the call; ws2_32 is already linked.
    let rc = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            0xffff,
            -5,
            &exclusive as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        // SAFETY: called immediately after failed setsockopt on same thread.
        Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }))
    }
}

fn reuse_disabled_bind(addr: SocketAddr) -> std::io::Result<()> {
    let domain = match addr {
        SocketAddr::V4(_) => socket2::Domain::IPV4,
        SocketAddr::V6(_) => socket2::Domain::IPV6,
    };
    let socket = socket2::Socket::new(domain, socket2::Type::STREAM, None)?;
    socket.set_reuse_address(false)?;
    #[cfg(windows)]
    set_exclusive_address_use(&socket)?;
    socket.bind(&addr.into())?;
    Ok(())
}

/// Whether anything *accepts* on an address overlapping `addr` — the fact the
/// probe refuses on. Every occupied address whose dial comes back refused
/// (nothing accepts there) means the port is held only by closed sockets; a
/// dial that connects or fails for any other reason keeps the refusal.
///
/// A concrete interface address that takes a reuse-disabled bind cannot host a
/// listener overlapping `addr`, so skip its dial: interfaces that black-hole
/// traffic (tunnels, for example) would otherwise time out and look occupied.
fn listener_answers(addr: SocketAddr) -> bool {
    dial_targets(addr).into_iter().any(|target| {
        if reuse_disabled_bind(target).is_ok() {
            return false;
        }
        dial(target) != Dial::Silent
    })
}

/// What a connection probe learned about one dial target.
#[derive(Debug, PartialEq, Eq)]
enum Dial {
    /// A listener answered — it holds traffic on this address.
    Answered,
    /// The kernel refused the connection: nothing accepts there.
    Silent,
    /// The dial itself failed (no route, no scope, a black-holing firewall):
    /// a listener cannot be told from a dead address.
    Inconclusive,
}

/// One connection probe against `target`. A listener that accepts nothing
/// (wedged backlog) still completes the TCP handshake, so it reads as
/// `Answered` — the conservative direction for a guard.
fn dial(target: SocketAddr) -> Dial {
    match std::net::TcpStream::connect_timeout(&target, DIAL_TIMEOUT) {
        Ok(_) => Dial::Answered,
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => Dial::Silent,
        Err(_) => Dial::Inconclusive,
    }
}

/// How long one connection probe waits before giving up on an address. The
/// probes only run on the port-conflict path, and only a black-holing target
/// burns the whole budget.
const DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// Where a connection probe must dial to learn whether a listener holds a
/// bind target: the address itself when it is specific, and — a wildcard has
/// no dialable address of its own — loopback first, then every local
/// interface address of the same family, since a foreign listener on any of
/// them is one whose traffic the wildcard bind would steal. Link-local
/// addresses (169.254/16, fe80::/10) are left out: they cannot be dialed
/// without a scope id, so a probe would learn nothing from them.
fn dial_targets(addr: SocketAddr) -> Vec<SocketAddr> {
    if !addr.ip().is_unspecified() {
        return vec![addr];
    }
    let port = addr.port();
    let loopback = match addr {
        SocketAddr::V4(_) => SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::V6(_) => SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    };
    let mut targets = vec![loopback];
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for interface in interfaces {
            let ip = interface.ip();
            let link_local = match ip {
                std::net::IpAddr::V4(v4) => v4.octets()[0] == 169 && v4.octets()[1] == 254,
                std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
            };
            if ip.is_loopback() || link_local || ip.is_ipv4() != addr.is_ipv4() {
                continue;
            }
            targets.push(SocketAddr::new(ip, port));
        }
    }
    targets
}

/// `AddrInUse` → the operator-facing boot error (naming the overlap hazard);
/// every other error passes through untouched. Stays an `io::Error` so the
/// CLI labels gateway-start failures with its own "Gateway error:" prefix
/// exactly once.
fn map_addr_in_use(error: std::io::Error, addr: SocketAddr) -> std::io::Error {
    if error.kind() != std::io::ErrorKind::AddrInUse {
        return error;
    }
    let probe_hint = if cfg!(windows) {
        format!("or `netstat -ano | findstr :{}` on Windows", addr.port())
    } else {
        format!("or `lsof -i :{}` on macOS/Linux", addr.port())
    };
    std::io::Error::new(
        error.kind(),
        format!(
            "address {addr} is already in use — is a gateway already running? \
             Booting beside it is refused even when a different bind address \
             would appear to work: on macOS a specific-IP listener silently \
             steals localhost traffic from a wildcard one on the same port. \
             Check `oxagent gateway status` ({probe_hint})",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn agent_pool_builds_from_the_default_config() {
        // Use a tempdir for the workspace so the test doesn't depend on the
        // repo-relative .workspaces/ dir, which is gitignored and absent in a
        // fresh CI checkout (the default config workspace points there).
        let workspace = tempfile::tempdir().expect("temp workspace");
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.model = "test-model".to_string();
        if let Some(agent) = config.multi_agent.agents.get_mut("local") {
            agent.provider.model = "test-model".to_string();
        }
        let config = Arc::new(config);
        // Avoid a real network bind in the unit test.
        let memory_path = config.agent.workspace.join("test_memory.db");
        let memory = runtime::memory::Store::open_sqlite(&memory_path)
            .await
            .unwrap();

        let agents = AgentPool::from_config(Arc::clone(&config), memory).await;
        assert!(agents.is_ok());
    }

    #[test]
    fn write_pid_file_records_current_process() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config_path = dir.path().join("config.toml");
        write_pid_file(&config_path);
        let pid_str =
            std::fs::read_to_string(dir.path().join("gateway.pid")).expect("PID file should exist");
        let pid: u32 = pid_str.trim().parse().expect("PID should be a number");
        assert_eq!(pid, std::process::id());
    }

    /// A foreign wildcard holder
    /// (`0.0.0.0:P`, exactly what a plain `TcpListener::bind` leaves behind)
    /// must make the strict probe refuse a specific-IP bind on the same port
    /// — the overlap `SO_REUSEADDR` would otherwise let through silently.
    #[test]
    fn strict_probe_refuses_a_specific_bind_beside_a_foreign_wildcard_listener() {
        let wildcard = std::net::TcpListener::bind("0.0.0.0:0").expect("wildcard holder");
        let port = wildcard.local_addr().expect("local addr").port();
        let error = strict_bind_probe(SocketAddr::from(([127, 0, 0, 1], port)))
            .expect_err("probe must refuse the wildcard/specific overlap");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }

    /// The mirror direction: a gateway configured for the wildcard must not
    /// boot beside a foreign specific-IP holder either — same silent traffic
    /// split, with the foreign listener winning the specific address.
    #[test]
    fn strict_probe_refuses_a_wildcard_bind_beside_a_foreign_specific_listener() {
        let specific = std::net::TcpListener::bind("127.0.0.1:0").expect("specific holder");
        let port = specific.local_addr().expect("local addr").port();
        let error = strict_bind_probe(SocketAddr::from(([0, 0, 0, 0], port)))
            .expect_err("probe must refuse the wildcard/specific overlap");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }

    #[test]
    fn strict_probe_allows_a_listener_on_a_disjoint_loopback_address() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("holder");
        let port = holder.local_addr().unwrap().port();
        let other = SocketAddr::from(([127, 0, 0, 2], port));
        // Some platforms require an explicit alias for a second loopback IP.
        if std::net::TcpListener::bind(("127.0.0.2", 0)).is_ok() {
            strict_bind_probe(other).expect("disjoint addresses may share a port");
        }
    }

    /// A genuinely free port probes clean — the guard refuses overlaps, not
    /// every bind.
    #[test]
    fn strict_probe_passes_on_a_free_port() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("holder");
        let port = holder.local_addr().expect("local addr").port();
        drop(holder);
        strict_bind_probe(SocketAddr::from(([127, 0, 0, 1], port)))
            .expect("a freed port must probe clean");
    }

    /// The restart shape: one connection the gateway accepted and closed
    /// server-side (its shutdown closing the live streams), the listener gone,
    /// and the kernel still holding that connection's socket on the port.
    /// Returns the port once a reuse-disabled bind refuses it — the state the
    /// probe has to look past.
    fn port_left_in_time_wait() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("local addr").port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let (accepted, _) = listener.accept().expect("accept");
        drop(accepted);
        drop(listener);
        drop(client);
        #[cfg(windows)]
        // Windows binds do not block on TIME_WAIT sockets, so nothing refuses
        // the port once the connection is closed server-side.
        std::thread::sleep(std::time::Duration::from_millis(100));
        #[cfg(unix)]
        {
            for _ in 0..40 {
                if let Err(error) = reuse_disabled_bind(SocketAddr::from(([127, 0, 0, 1], port))) {
                    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse, "{error}");
                    return port;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("the closed connection never held the port — nothing to probe past");
        }
        #[cfg(windows)]
        port
    }

    /// A port left in TIME_WAIT holds no listener, so the probe must look
    /// past it: refusing here is what wedged every gateway restart (the
    /// broadcast toggle, the token rotation) for as long as the kernel kept
    /// the previous gateway's closed connections.
    #[test]
    fn strict_probe_allows_a_port_left_in_time_wait() {
        let port = port_left_in_time_wait();
        strict_bind_probe(SocketAddr::from(([0, 0, 0, 0], port)))
            .expect("a TIME_WAIT-only port must probe clean");
        strict_bind_probe(SocketAddr::from(([127, 0, 0, 1], port)))
            .expect("a TIME_WAIT-only port must probe clean");
    }

    /// End to end the restart boot: the listener binds a port the previous
    /// gateway's closed connections still hold, because nothing answers on it.
    ///
    /// The candidate port comes from the host's ephemeral range, so an
    /// unrelated outgoing connection can claim it between the probe and the
    /// bind — a race with the kernel's allocator, not with this code, and one
    /// a full-workspace run makes likely (33 test binaries share the pool;
    /// observed once as `AddrInUse` on a port with no listener). Every attempt
    /// builds its own TIME_WAIT state on a fresh port, so a lost race costs an
    /// attempt while a real regression — a probe that stops looking past
    /// TIME_WAIT — fails all of them.
    #[tokio::test]
    async fn bind_listener_binds_a_port_left_in_time_wait() {
        const ATTEMPTS: usize = 5;
        for attempt in 1..=ATTEMPTS {
            let port = port_left_in_time_wait();
            match bind_listener(SocketAddr::from(([127, 0, 0, 1], port))).await {
                Ok(listener) => {
                    assert_eq!(listener.local_addr().expect("local addr").port(), port);
                    return;
                }
                Err(error) if attempt < ATTEMPTS => {
                    eprintln!("attempt {attempt}/{ATTEMPTS} lost port {port}: {error}");
                }
                Err(error) => panic!(
                    "the restart must bind a TIME_WAIT-only port ({ATTEMPTS} attempts, \
                     every one lost to another socket): {error}"
                ),
            }
        }
    }

    /// A wildcard bind target has no dialable address of its own: the probe
    /// must reach loopback — where a foreign specific-IP listener hides from
    /// a wildcard bind — and every other local address of the family, or a
    /// listener there would be invisible to the guard.
    #[test]
    fn dial_targets_cover_loopback_for_a_wildcard() {
        let targets = dial_targets(SocketAddr::from(([0, 0, 0, 0], 18789)));
        assert!(targets.contains(&SocketAddr::from(([127, 0, 0, 1], 18789))));
        assert!(targets.iter().all(|target| target.port() == 18789));
        assert_eq!(
            dial_targets(SocketAddr::from(([127, 0, 0, 1], 18789))),
            vec![SocketAddr::from(([127, 0, 0, 1], 18789))]
        );
    }

    /// End to end: the listener a gateway boot would use refuses the
    /// overlapping port, with the operator-facing explanation in the error.
    #[tokio::test]
    async fn bind_listener_refuses_the_overlapping_boot() {
        let wildcard = std::net::TcpListener::bind("0.0.0.0:0").expect("wildcard holder");
        let port = wildcard.local_addr().expect("local addr").port();
        let error = bind_listener(SocketAddr::from(([127, 0, 0, 1], port)))
            .await
            .expect_err("the overlapping gateway must not boot");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        let message = error.to_string();
        assert!(message.contains("silently steals"), "{message}");
        assert!(message.contains("gateway status"), "{message}");
    }

    /// End to end happy path: a free port binds and the listener works.
    #[tokio::test]
    async fn bind_listener_serves_a_free_port() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("holder");
        let port = holder.local_addr().expect("local addr").port();
        drop(holder);
        let listener = bind_listener(SocketAddr::from(([127, 0, 0, 1], port)))
            .await
            .expect("a freed port must bind");
        assert_eq!(listener.local_addr().expect("local addr").port(), port);
    }

    /// Bound on any single raw-HTTP read in the shutdown test.
    #[cfg(unix)]
    const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

    /// Issue a raw HTTP request over a fresh connection and return
    /// `(status_line, stream)` — the caller holds the stream to keep the
    /// connection alive. Raw TCP (no test HTTP client dep) because what this
    /// exercises is exactly connection lifetime, not request semantics.
    /// Every read is bounded: a gateway that never answers must fail the
    /// test, not hang it. The only caller is the unix shutdown test.
    #[cfg(unix)]
    async fn raw_request(
        addr: std::net::SocketAddr,
        request: &str,
    ) -> std::io::Result<(String, tokio::net::TcpStream)> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut buffer = Vec::new();
        let mut byte = [0u8; 1];
        // Status line + headers, ending at the blank line.
        loop {
            let read = tokio::time::timeout(READ_DEADLINE, stream.read(&mut byte)).await??;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "connection closed before headers completed",
                ));
            }
            buffer.push(byte[0]);
            if buffer.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let headers = String::from_utf8_lossy(&buffer).into_owned();
        let status = headers.lines().next().unwrap_or_default().to_string();
        Ok((status, stream))
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parent_death_shutdown_releases_a_held_sse_stream_within_budget() {
        // G8 end-to-end: the parent watchdog fires the same shutdown path a
        // SIGTERM takes. An authorized SSE stream that never closes (the
        // stand-in for a paired device that never saw the quit) must not
        // hold the exit open past the connection-drain cap — before the
        // cap, serve() hung on such connections until the desktop shell's
        // SIGKILL, and the run drain + shutdown finalization behind it
        // never ran (the 17 "Run interrupted by shutdown" orphans).
        // Multi-thread runtime: serve()'s boot does real work (SQLite
        // migrations, git probes) that must not starve the accept loop.
        let workspace = tempfile::tempdir().unwrap();
        let config_dir = tempfile::tempdir().unwrap();
        let config_path = config_dir.path().join("config.toml");

        // Bind-and-drop picks a free port so parallel tests can't collide.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.model = "test-model".to_string();
        config.gateway.port = port;
        config.gateway.bind = "127.0.0.1".to_string();
        config.gateway.web_ui = Some(false);
        // Isolate the memory store too: Config::default() points memory_path
        // at the operator's real ~/.oxagent/memory.db, and a real serve() boot
        // here would run schema migrations against it (or refuse to boot when
        // the running app's schema is newer than this checkout's).
        config.agent.memory_path = workspace.path().join("memory.db");
        let config = Arc::new(config);

        // The dummy parent: serve()'s watchdog polls this pid; killing it
        // fires the graceful shutdown exactly as a SIGTERM would.
        let mut parent = std::process::Command::new("sleep")
            .arg("30")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn dummy parent");
        let parent_pid = parent.id();

        let serve_task = tokio::spawn(serve(
            Arc::clone(&config),
            config_path.clone(),
            Some(parent_pid),
        ));

        // Readiness: the token file appears after a successful bind and
        // /health is the open liveness probe. Boot does real work (schema
        // migrations on a fresh DB); the budget is generous, every read in
        // raw_request is deadline-bound, and the overall test is bounded by
        // the serve timeout at the end.
        let token_path = config::gateway_token::token_file_path(&config_path);
        let mut token = String::new();
        for _ in 0..600 {
            if let Ok(text) = std::fs::read_to_string(&token_path) {
                token = text.trim().to_string();
                if !token.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(!token.is_empty(), "gateway must publish its auth token");
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut healthy = false;
        for _ in 0..600 {
            // A refused connection is the gateway still booting — retry, and
            // treat a bounded read failure the same way.
            if let Ok((status, _)) = raw_request(
                addr,
                "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .await
            {
                if status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.0 200") {
                    healthy = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(healthy, "gateway must become healthy");

        // The SSE route 404s on a missing session — create one first.
        let auth = format!("Authorization: Bearer {token}\r\n");
        let body = r#"{"session_id":"sess-g8-e2e","title":"g8"}"#;
        let create = format!(
            "POST /api/v1/sessions HTTP/1.1\r\nHost: localhost\r\n{auth}\
             content-type: application/json\r\ncontent-length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        let (status, _) = raw_request(addr, &create)
            .await
            .expect("session create request");
        assert!(
            status.starts_with("HTTP/1.1 2"),
            "session create must succeed, got: {status}"
        );

        // Hold an authorized SSE stream open — an in-flight response that
        // never completes is what held serve() open before the cap.
        let sse_request = format!(
            "GET /api/v1/sessions/sess-g8-e2e/oxloop/events HTTP/1.1\r\n\
             Host: localhost\r\n{auth}\r\n"
        );
        let (status, _held) = raw_request(addr, &sse_request)
            .await
            .expect("open the events stream");
        assert!(
            status.starts_with("HTTP/1.1 2"),
            "the events stream must open, got: {status}"
        );

        // Fire the shutdown: serve() must return despite the held stream,
        // and inside the budget the desktop shell's SIGKILL would allow.
        let _ = parent.kill();
        let _ = parent.wait();
        let started = tokio::time::Instant::now();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(15), serve_task).await;
        let elapsed = started.elapsed();
        assert!(
            outcome.is_ok(),
            "serve() must return after the shutdown signal even with a held SSE stream"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(8),
            "the exit path must fit the shell's SIGKILL window, took {elapsed:?}"
        );
    }

    #[test]
    fn write_pid_file_overwrites_stale_entry() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config_path = dir.path().join("config.toml");
        // Simulate a stale PID from a crashed predecessor.
        std::fs::write(dir.path().join("gateway.pid"), "99999").unwrap();
        write_pid_file(&config_path);
        let pid_str = std::fs::read_to_string(dir.path().join("gateway.pid")).unwrap();
        assert_eq!(pid_str.trim(), std::process::id().to_string());
    }

    #[test]
    fn remove_pid_file_cleans_up() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config_path = dir.path().join("config.toml");
        write_pid_file(&config_path);
        assert!(dir.path().join("gateway.pid").exists());
        remove_pid_file(&config_path);
        assert!(!dir.path().join("gateway.pid").exists());
    }

    #[test]
    fn remove_pid_file_silent_on_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config_path = dir.path().join("config.toml");
        // No PID file — should not panic.
        remove_pid_file(&config_path);
        assert!(!dir.path().join("gateway.pid").exists());
    }

    #[test]
    fn pid_file_path_is_sibling_of_config() {
        let path = pid_file_path(std::path::Path::new("/home/user/.oxagent/config.toml"));
        assert_eq!(path, PathBuf::from("/home/user/.oxagent/gateway.pid"));
    }

    // ---- Phase 0: startup recovery + terminal-persistence tests -------------
    //
    // These pin the startup-recovery contract: a run left "running" when the
    // gateway crashed must be marked terminal on restart, the transition must
    // be idempotent (a second recovery pass is a no-op), and the durable row
    // must reflect the terminal status. Phase 6 moves recovery into the
    // runtime lifecycle; these tests follow it there unchanged.

    /// Helper: a tempdir-backed persistent `Memory` (real SQLite), like the
    /// production gateway uses. `load_persistent` runs the schema migrations.
    /// Recovery semantics depend on real persistence; the in-memory backend
    /// no-ops writes.
    async fn persistent_memory() -> (tempfile::TempDir, Arc<runtime::memory::Store>) {
        let dir = tempfile::tempdir().expect("temp memory dir");
        let path = dir.path().join("recovery.db");
        let memory = Memory::load_persistent(&path)
            .await
            .expect("load persistent memory");
        (dir, Arc::new(runtime::memory::Store::from(memory)))
    }

    #[tokio::test]
    async fn recovery_marks_active_swarm_runs_interrupted() {
        let (_dir, memory) = persistent_memory().await;

        // Seed two active runs + one already-terminal run. (The v37 session
        // FK requires the parent session rows to exist first.)
        let now = chrono::Utc::now();
        {
            let m = memory.as_ref();
            m.ensure_session(&"sess-1".to_string()).await;
            m.ensure_session(&"sess-2".to_string()).await;
            m.ensure_session(&"sess-3".to_string()).await;
            m.upsert_swarm_run(
                "swarm-a",
                "sess-1",
                "goal A",
                "running",
                3,
                "workspace",
                &now,
                None,
                None,
                None,
            )
            .await
            .unwrap();
            m.upsert_swarm_run(
                "swarm-b",
                "sess-2",
                "goal B",
                "running",
                2,
                "workspace",
                &now,
                None,
                None,
                None,
            )
            .await
            .unwrap();
            m.upsert_swarm_run(
                "swarm-done",
                "sess-3",
                "goal C",
                "completed",
                1,
                "workspace",
                &now,
                Some(&now),
                None,
                None,
            )
            .await
            .unwrap();
        }

        // Recovery transitions the two active runs to "interrupted".
        let count = runtime::recover_interrupted_swarm_runs(&memory)
            .await
            .unwrap();
        assert_eq!(count, 2, "both active runs recovered");

        let a = memory.get_swarm_run("swarm-a").await.unwrap().unwrap();
        assert_eq!(a.status, "interrupted");
        assert!(a.finished_at.is_some(), "recovery stamps finished_at");
        assert!(a.error.as_deref().unwrap().contains("restarted"));

        let b = memory.get_swarm_run("swarm-b").await.unwrap().unwrap();
        assert_eq!(b.status, "interrupted");

        // The already-terminal run is untouched.
        let done = memory.get_swarm_run("swarm-done").await.unwrap().unwrap();
        assert_eq!(done.status, "completed", "terminal runs are not re-marked");
    }

    #[tokio::test]
    async fn recovery_is_idempotent_swarm() {
        // A second recovery pass after the first must be a no-op: there are no
        // active runs left to transition. Guards against double-recovery on a
        // flaky startup path.
        let (_dir, memory) = persistent_memory().await;
        let now = chrono::Utc::now();
        {
            let m = memory.as_ref();
            // The v37 session FK requires the parent session row first.
            m.ensure_session(&"sess".to_string()).await;
            m.upsert_swarm_run(
                "swarm-1",
                "sess",
                "goal",
                "running",
                2,
                "workspace",
                &now,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        }
        let first = runtime::recover_interrupted_swarm_runs(&memory)
            .await
            .unwrap();
        assert_eq!(first, 1);
        let second = runtime::recover_interrupted_swarm_runs(&memory)
            .await
            .unwrap();
        assert_eq!(second, 0, "second recovery pass recovers nothing");
    }

    #[tokio::test]
    async fn recovery_marks_active_router_runs_interrupted() {
        let (_dir, memory) = persistent_memory().await;
        let now = chrono::Utc::now();
        // Router runs require a session row (FK enforced).
        memory
            .create_session(
                "sess-r".to_string(),
                runtime::memory::SessionMetadata::default(),
            )
            .await
            .unwrap();
        {
            let m = memory.as_ref();
            m.upsert_router_run(
                "router-a",
                "sess-r",
                "hello",
                "running",
                Some("local"),
                Some("small"),
                Some("prompt"),
                Some(0.9),
                Some("looks simple"),
                Some(10),
                Some(5),
                &now,
                None,
            )
            .await
            .unwrap();
        }

        let count = runtime::recover_interrupted_router_runs(&memory)
            .await
            .unwrap();
        assert_eq!(count, 1);

        let row = memory.get_router_run("router-a").await.unwrap().unwrap();
        assert_eq!(row.status, "interrupted");
        assert!(row.finished_at.is_some(), "recovery stamps finished_at");
    }

    #[tokio::test]
    async fn recovery_is_idempotent_router() {
        let (_dir, memory) = persistent_memory().await;
        let now = chrono::Utc::now();
        memory
            .create_session(
                "sess-r2".to_string(),
                runtime::memory::SessionMetadata::default(),
            )
            .await
            .unwrap();
        {
            let m = memory.as_ref();
            m.upsert_router_run(
                "router-1", "sess-r2", "msg", "running", None, None, None, None, None, None, None,
                &now, None,
            )
            .await
            .unwrap();
        }
        let first = runtime::recover_interrupted_router_runs(&memory)
            .await
            .unwrap();
        assert_eq!(first, 1);
        let second = runtime::recover_interrupted_router_runs(&memory)
            .await
            .unwrap();
        assert_eq!(second, 0, "second recovery pass recovers nothing");
    }

    #[tokio::test]
    async fn recovery_with_no_active_runs_returns_zero() {
        // An empty/terminal-only DB must recover nothing and never error —
        // the happy path on a clean restart.
        let (_dir, memory) = persistent_memory().await;
        assert_eq!(
            runtime::recover_interrupted_swarm_runs(&memory)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            runtime::recover_interrupted_router_runs(&memory)
                .await
                .unwrap(),
            0
        );
    }
}

#[cfg(test)]
mod tls_listener_tests {
    use super::load_tls;

    fn mint_pair(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let minted = crate::tls_cert::generate_self_signed(&["localhost".to_string()]).unwrap();
        let cert = dir.join("gateway-cert.pem");
        let key = dir.join("gateway-key.pem");
        std::fs::write(&cert, &minted.cert_pem).unwrap();
        std::fs::write(&key, &minted.key_pem).unwrap();
        (cert, key)
    }

    #[tokio::test]
    async fn a_minted_pair_loads_for_the_tls_listener() {
        // The end-to-end shape of `[gateway] tls`: what `oxagent gateway cert`
        // writes is exactly what the listener accepts, with no conversion step.
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = mint_pair(dir.path());
        let tls = config::TlsConfig {
            cert,
            key,
            port: None,
        };
        assert!(
            load_tls(&tls).await.is_ok(),
            "a minted cert/key pair must load for the TLS listener"
        );
    }

    #[tokio::test]
    async fn a_foreign_key_is_refused_loudly() {
        // Cert from one mint, key from another: boot must fail rather than
        // serve an identity no client can verify.
        let dir = tempfile::tempdir().unwrap();
        let (cert, _) = mint_pair(dir.path());
        let other = tempfile::tempdir().unwrap();
        let (_, key) = mint_pair(other.path());
        let tls = config::TlsConfig {
            cert,
            key,
            port: None,
        };
        assert!(
            load_tls(&tls).await.is_err(),
            "a mismatched pair must not reach the listener"
        );
    }

    #[tokio::test]
    async fn a_missing_file_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let tls = config::TlsConfig {
            cert: dir.path().join("absent-cert.pem"),
            key: dir.path().join("absent-key.pem"),
            port: None,
        };
        let error = load_tls(&tls).await.expect_err("absent files cannot load");
        assert!(
            error.to_string().contains("absent-cert.pem"),
            "the error must name the file: {error}"
        );
    }
}
