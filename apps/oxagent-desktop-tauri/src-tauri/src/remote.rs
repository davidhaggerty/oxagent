//! Pairing and remote-access surface: Wi-Fi/LAN address selection,
//! `[gateway] bind` rewriting (comment- and order-preserving), the QR
//! pairing payload, the broadcast toggle, and the reachability self-check
//! the pairing modal runs before it shows a QR.

use super::{generate_session_token, load_or_mint_gateway_token, loopback_host, GatewayManager};
use tauri::State;

/// Pick the LAN IPv4 to pair over: the first private-range address (10/8,
/// 172.16/12, 192.168/16), excluding loopback and link-local 169.254/16.
/// Pure — unit-tested.
pub(crate) fn select_lan_ip(ips: &[std::net::IpAddr]) -> Option<String> {
    ips.iter().find_map(|ip| match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            let private = o[0] == 10
                || (o[0] == 172 && (16..32).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168);
            let excluded = o[0] == 127 || (o[0] == 169 && o[1] == 254);
            (private && !excluded).then(|| v4.to_string())
        }
        std::net::IpAddr::V6(_) => None,
    })
}

/// This machine's LAN (same-Wi-Fi) address — the zero-install pairing path.
fn lan_ip() -> Option<String> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    select_lan_ip(
        &interfaces
            .iter()
            .map(|iface| iface.ip())
            .collect::<Vec<_>>(),
    )
}

/// Whether the gateway's config binds beyond loopback (the config key is
/// absent → the gateway's loopback default). Drives the modal's broadcast
/// state — off means nothing on the network can reach this Mac.
pub(crate) fn gateway_binds_beyond_loopback(config_dir: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(config_dir.join("config.toml")) else {
        return false;
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    match doc
        .get("gateway")
        .and_then(|item| item.as_table())
        .and_then(|table| table.get("bind"))
        .and_then(|value| value.as_str())
    {
        Some(bind) => !matches!(bind.trim(), "127.0.0.1" | "localhost" | "::1"),
        None => false,
    }
}

/// Rewrite (or create) the `[gateway] bind` key in a config.toml body using
/// toml_edit, so every other key, comment, and ordering survive verbatim.
/// An empty/missing file becomes a minimal document with just the key.
///
/// `token: Some(_)` additionally writes `[gateway.auth] token` in the same
/// pass. The gateway's `Config::validate` REJECTS a non-loopback bind without
/// an explicit config token at load time — the spawner's env handoff
/// (`OXAGENT_GATEWAY_TOKEN`) only takes effect after validation succeeds, so
/// a bind rewrite that skips the token guarantees the restarted gateway dies
/// before binding and can never come back up. `None` leaves `[gateway.auth]`
/// untouched (the caller passes it when the config already carries a usable
/// explicit token).
pub(crate) fn set_gateway_bind(
    text: &str,
    bind: &str,
    token: Option<&str>,
) -> Result<String, String> {
    let trimmed = text.trim();
    let mut doc = if trimmed.is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        trimmed
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| format!("config.toml is not valid TOML: {error}"))?
    };
    let table = doc
        .entry("gateway")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            table.into()
        })
        .as_table_mut()
        .ok_or_else(|| "`gateway` exists in config.toml but is not a table".to_string())?;
    table.insert("bind", toml_edit::value(bind));
    if let Some(token) = token {
        let auth = table
            .entry("auth")
            .or_insert_with(|| {
                let mut auth = toml_edit::Table::new();
                auth.set_implicit(true);
                auth.into()
            })
            .as_table_mut()
            .ok_or_else(|| "`gateway.auth` exists in config.toml but is not a table".to_string())?;
        auth.insert("token", toml_edit::value(token));
    }
    Ok(doc.to_string())
}

/// One address a phone can dial, with the scope a human recognizes. Wi-Fi
/// first: a phone on this Mac's network reaches the LAN address with no
/// setup; the operator-supplied address is the path anywhere else.
#[derive(Debug, serde::Serialize)]
pub(crate) struct PairingHost {
    pub(crate) ip: String,
    /// `"wifi"` | `"custom"` — drives the picker's labels and the modal's
    /// scope note.
    pub(crate) kind: &'static str,
    pub(crate) label: &'static str,
    /// `http://<ip>:<port>` — the address alone, for display and the
    /// reachability self-check.
    pub(crate) origin: String,
}

/// What the Pair-a-Device modal needs to render a QR: every address a phone
/// can dial, the gateway port, the auth token to encode, and whether the
/// gateway currently accepts connections from the network at all.
#[derive(serde::Serialize)]
pub(crate) struct RemotePairingInfo {
    /// Reachable addresses, Wi-Fi first, empty when this Mac has no network
    /// address to pair over. Each carries the full origin so the webview never
    /// has to assemble one.
    hosts: Vec<PairingHost>,
    port: u16,
    token: String,
    broadcast_enabled: bool,
    /// SHA-256 of the certificate the gateway serves (lowercase hex), when
    /// `[gateway] tls` is configured. The QR carries it so the client can pin
    /// the identity it reached instead of trusting any certificate on the path.
    tls_fingerprint: Option<String>,
}

#[tauri::command]
pub(crate) fn remote_pairing_info(
    manager: State<'_, GatewayManager>,
    base_url: String,
) -> Result<RemotePairingInfo, String> {
    let (_, port) = loopback_host(&base_url)?;
    // `[gateway] tls` changes what a phone dials — a second listener on its own
    // port — so the host list, the port, and the pin travel together: an https
    // origin without the fingerprint would be an untrusted address, and a
    // fingerprint without https would be noise.
    let tls = pairing_tls(&manager.config_dir);
    let scheme = if tls.is_some() { "https" } else { "http" };
    let dial_port = tls.as_ref().map_or(port, |tls| tls.port);
    let mut hosts = Vec::new();
    if let Some(ip) = lan_ip() {
        hosts.push(pairing_host(ip, "wifi", "Wi-Fi", dial_port, scheme));
    }
    // The operator's own address is what makes a pairing work from another
    // network: a VPN address, a domain they front, or a forwarded port. Stored
    // as a finished origin — the shell never guesses a scheme or a port for it.
    if let Some(origin) = read_pairing_origin(&manager.config_dir) {
        hosts.push(PairingHost {
            ip: origin_host(&origin),
            kind: "custom",
            label: "Custom",
            origin,
        });
    }
    Ok(RemotePairingInfo {
        hosts,
        port: dial_port,
        token: manager.effective_gateway_token().unwrap_or_default(),
        broadcast_enabled: gateway_binds_beyond_loopback(&manager.config_dir),
        tls_fingerprint: tls.map(|tls| tls.fingerprint_sha256),
    })
}

pub(crate) fn pairing_host(
    ip: String,
    kind: &'static str,
    label: &'static str,
    port: u16,
    scheme: &str,
) -> PairingHost {
    PairingHost {
        origin: format!("{scheme}://{ip}:{port}"),
        ip,
        kind,
        label,
    }
}

/// What the gateway serves when `[gateway] tls` names a pair: the SHA-256 of
/// the certificate (lowercase hex — what a client pins) and the file it came
/// from. Read from the config the gateway was launched with, so a config edit
/// takes effect with the restart the shell performs anyway.
pub(crate) struct PairingTls {
    pub(crate) fingerprint_sha256: String,
    /// The HTTPS listener's port — what a phone dials, distinct from the plain
    /// port the local clients use.
    pub(crate) port: u16,
}

/// The TLS identity the gateway is configured to serve, or `None` for plain
/// HTTP. Unknown/partial shapes degrade to `None` rather than inventing a pin
/// the phone would then refuse.
fn pairing_tls(config_dir: &std::path::Path) -> Option<PairingTls> {
    let text = std::fs::read_to_string(config_dir.join("config.toml")).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let gateway = doc.get("gateway")?.as_table()?;
    let tls = gateway.get("tls")?.as_table()?;
    let cert = tls.get("cert")?.as_str()?;
    let plain_port = gateway
        .get("port")
        .and_then(|value| value.as_integer())
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(18789);
    let port = tls
        .get("port")
        .and_then(|value| value.as_integer())
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or_else(|| plain_port.saturating_add(1));
    let pem = std::fs::read(cert).ok()?;
    let fingerprint_sha256 = cert_fingerprint_sha256(&pem)?;
    Some(PairingTls {
        fingerprint_sha256,
        port,
    })
}

/// SHA-256 over the certificate's DER, lowercase hex. The first CERTIFICATE
/// block wins — a minted pair carries exactly one, and a chain's leaf is first
/// by convention.
fn cert_fingerprint_sha256(pem: &[u8]) -> Option<String> {
    use sha2::{Digest, Sha256};
    let der = pem_first_certificate_der(pem)?;
    let digest = Sha256::digest(&der);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn pem_first_certificate_der(pem: &[u8]) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let text = std::str::from_utf8(pem).ok()?;
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let body: String = text
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != BEGIN)
        .skip(1)
        .take_while(|line| *line != END)
        .collect();
    if body.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// Where the operator-supplied pairing address lives. Not a secret — a host
/// name or URL is public information — so it sits in the config dir beside
/// `config.toml` rather than in the keychain.
fn pairing_address_path(config_dir: &std::path::Path) -> std::path::PathBuf {
    config_dir.join("pairing-address")
}

fn read_pairing_origin(config_dir: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(pairing_address_path(config_dir)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// The host part of a stored origin. Pairing-activity peers arrive as bare
/// addresses, so this is what makes "is that this Mac itself?" answerable
/// against a picker entry that carries a scheme and maybe a port.
fn origin_host(origin: &str) -> String {
    let authority = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host.to_string(),
        _ => authority.to_string(),
    }
}

/// Normalize an operator-entered pairing address into a dialable origin.
///
/// Accepts `host`, `host:port`, `http://host[:port]`, or `https://host[:port]`.
/// A bare host means plain HTTP on this gateway's own port — the LAN shape the
/// QR has always carried. An explicit scheme or port is taken as given, so an
/// operator fronting the gateway with TLS gets an `https://` code without this
/// shell knowing anything about their proxy. Paths, credentials, and
/// whitespace are refused: the value becomes a QR code, so it must be exactly
/// an origin. Pure — unit-tested.
pub(crate) fn normalize_pairing_origin(raw: &str, gateway_port: u16) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an address, or clear the field to remove it.".to_string());
    }
    let (scheme, rest) = match trimmed.split_once("://") {
        Some(("http", rest)) => ("http", rest),
        Some(("https", rest)) => ("https", rest),
        Some(_) => return Err("Only http:// and https:// are accepted.".to_string()),
        None => ("http", trimmed),
    };
    // Judged on what follows the scheme: a path or a credential in the
    // authority is what makes a value undialable as an origin, while the
    // scheme's own slashes are part of a legitimate URL.
    if rest
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
    {
        return Err(
            "An address is a host plus an optional port — no path, no credentials.".to_string(),
        );
    }
    let (host, port) = split_host_port(rest)?;
    validate_pairing_host(&host)?;
    let origin = match (scheme, port) {
        ("https", Some(port)) => format!("https://{host}:{port}"),
        ("https", None) => format!("https://{host}"),
        ("http", Some(port)) => format!("http://{host}:{port}"),
        ("http", None) => format!("http://{host}:{gateway_port}"),
        _ => return Err("Only http:// and https:// are accepted.".to_string()),
    };
    Ok(origin)
}

/// Split `host[:port]`, tolerating a bracketed IPv6 literal and a bare IPv6
/// literal (which carries colons of its own and no port). A bracketed literal
/// keeps its brackets: they are part of an IPv6 origin's authority.
fn split_host_port(value: &str) -> Result<(String, Option<u16>), String> {
    if let Some(rest) = value.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| "An IPv6 address needs its closing bracket.".to_string())?;
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("That is not a valid IPv6 address.".to_string());
        }
        if tail.is_empty() {
            return Ok((format!("[{host}]"), None));
        }
        let port = parse_port(
            tail.strip_prefix(':')
                .ok_or_else(|| "Write the port as :<number>.".to_string())?,
        )?;
        return Ok((format!("[{host}]"), Some(port)));
    }
    if value.parse::<std::net::Ipv6Addr>().is_ok() {
        return Ok((format!("[{value}]"), None));
    }
    match value.rsplit_once(':') {
        Some((host, port)) => Ok((host.to_string(), Some(parse_port(port)?))),
        None => Ok((value.to_string(), None)),
    }
}

fn parse_port(value: &str) -> Result<u16, String> {
    let port = value
        .parse::<u16>()
        .map_err(|_| "That port is not a number between 1 and 65535.".to_string())?;
    if port == 0 {
        return Err("That port is not a number between 1 and 65535.".to_string());
    }
    Ok(port)
}

/// A host is an IP literal (bracketed or bare) or a DNS-style name:
/// dot-separated labels of letters, digits, and dashes, no leading or trailing
/// dash, at most 253 bytes overall.
fn validate_pairing_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("Enter a host name or IP address.".to_string());
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|trimmed| trimmed.strip_suffix(']'))
        .unwrap_or(host);
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    if bare.len() > 253 {
        return Err("That host name is too long.".to_string());
    }
    for label in bare.split('.') {
        let valid = !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-');
        if !valid {
            return Err(
                "Use a host name (letters, digits, dashes, dots) or an IP address.".to_string(),
            );
        }
    }
    Ok(())
}

/// Save (or clear) the address a phone should reach this gateway by. A bare
/// host is resolved against the gateway's own port here, so the stored origin
/// is exactly the URL the QR encodes. Display configuration, not a credential
/// — nothing about this changes what the gateway binds or accepts.
#[tauri::command]
pub(crate) fn set_pairing_address(
    manager: State<'_, GatewayManager>,
    base_url: String,
    address: String,
) -> Result<(), String> {
    let (_, port) = loopback_host(&base_url)?;
    let path = pairing_address_path(&manager.config_dir);
    if address.trim().is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("could not clear the pairing address: {error}"))?;
        }
        return Ok(());
    }
    let origin = normalize_pairing_origin(&address, port)?;
    std::fs::write(&path, origin)
        .map_err(|error| format!("could not save the pairing address: {error}"))
}

/// Whether a phone would actually be able to open the paired app at
/// `<host>:<port>`.
///
/// Generated where the shell can see it, but the failures are environment
/// failures the webview cannot observe from loopback: nothing listening (the
/// gateway is still bound to 127.0.0.1, or a firewall dropped the packet) and
/// nothing *served* (the running gateway binary was built without the frontend
/// `dist/`, so `/` answers with the JSON 404). Both look like a dead link on
/// the phone, and neither is diagnosable from there — so the modal asks before
/// it shows the QR.
#[derive(serde::Serialize)]
pub(crate) struct PairingReachability {
    /// The address answered at all.
    reachable: bool,
    /// ...and answered with the app shell, not an error.
    ui_served: bool,
    /// `"refused"` | `"timeout"` | `"error"` when unreachable, else `None`.
    failure: Option<String>,
    detail: Option<String>,
}

#[tauri::command]
pub(crate) async fn verify_pairing_reachability(
    manager: State<'_, GatewayManager>,
    host: String,
    port: u16,
) -> Result<PairingReachability, String> {
    // The address came from this shell a moment ago; re-validate anyway so a
    // crafted `host` can never turn this into a request against an arbitrary
    // target.
    let ip: std::net::IpAddr = host
        .parse()
        .map_err(|_| "Pairing host must be an IP address".to_string())?;
    // `[gateway] tls` makes this an HTTPS dial. The certificate is accepted
    // without validation on purpose: the probe sends no credential and answers
    // only "is the app being served there" from the operator's own machine.
    // The pin in the pairing payload is what authenticates the peer to the
    // phone, and a phone's trust decision is not this probe's call.
    let tls = pairing_tls(&manager.config_dir).is_some();
    let scheme = if tls { "https" } else { "http" };
    let client = if tls {
        reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .map_err(|error| error.to_string())?
    } else {
        manager.http.clone()
    };
    let url = format!("{scheme}://{ip}:{port}/");
    // The pooled client carries no request timeout (long-lived gateway streams
    // share its configuration), so the whole probe — connect, response, body —
    // is bounded here: a phone's first tap must not wait on a black-holed
    // address any longer than a human's patience.
    let probed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let response = client.get(&url).send().await?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        Ok::<_, reqwest::Error>((status, body))
    })
    .await;
    let (status, body) = match probed {
        Err(_) => {
            return Ok(PairingReachability {
                reachable: false,
                ui_served: false,
                failure: Some("timeout".to_string()),
                detail: Some(format!("{url} did not answer within 3s")),
            })
        }
        Ok(Err(error)) => {
            let refused = error.is_connect();
            return Ok(PairingReachability {
                reachable: false,
                ui_served: false,
                failure: Some(if refused { "refused" } else { "error" }.to_string()),
                detail: Some(error.to_string()),
            });
        }
        Ok(Ok(answered)) => answered,
    };
    // The app shell is HTML; the gateway's "no frontend was compiled in" miss
    // is a JSON body from a different route, which a phone renders as a blank
    // page — reachable, but not usable.
    let ui_served = status.is_success() && body.to_ascii_lowercase().contains("<!doctype html");
    Ok(PairingReachability {
        reachable: true,
        ui_served,
        failure: None,
        detail: Some(format!("{url} answered {status}")),
    })
}

/// Write `[gateway.auth] token` in a config.toml body using toml_edit, so
/// every other key, comment, and ordering survive verbatim. An empty/missing
/// file becomes a minimal document carrying just the token. Pure — the
/// rotation path's testable core (`set_gateway_bind` covers the bind+token
/// first-enable pass; this is the token-only rewrite rotation needs).
pub(crate) fn set_gateway_auth_token(text: &str, token: &str) -> Result<String, String> {
    let trimmed = text.trim();
    let mut doc = if trimmed.is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        trimmed
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| format!("config.toml is not valid TOML: {error}"))?
    };
    let gateway = doc
        .entry("gateway")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            table.into()
        })
        .as_table_mut()
        .ok_or_else(|| "`gateway` exists in config.toml but is not a table".to_string())?;
    let auth = gateway
        .entry("auth")
        .or_insert_with(|| {
            let mut auth = toml_edit::Table::new();
            auth.set_implicit(true);
            auth.into()
        })
        .as_table_mut()
        .ok_or_else(|| "`gateway.auth` exists in config.toml but is not a table".to_string())?;
    auth.insert("token", toml_edit::value(token));
    Ok(doc.to_string())
}

/// Regenerate the pairing token — the revocation path for the single-token
/// model. Mints a fresh 256-bit secret, writes it to `[gateway.auth] token`
/// in the config (the explicit token a non-loopback bind requires) and to the
/// stable `gateway-token` file (what the spawner hands the child and what the
/// pairing QR reads), then restarts the gateway child so the new secret takes
/// effect. Every paired device holds only the old token and drops dead.
#[tauri::command]
pub(crate) async fn rotate_gateway_token(
    manager: State<'_, GatewayManager>,
    base_url: String,
) -> Result<(), String> {
    let (host, port) = loopback_host(&base_url)?;
    // Clone the manager out of the request-scoped State — spawn_blocking
    // needs 'static (same pattern as set_remote_broadcast).
    let manager = manager.inner().clone();
    let config_path = manager.config_dir.join("config.toml");
    let existing = std::fs::read_to_string(&config_path).unwrap_or_default();
    let token = generate_session_token();
    let updated = set_gateway_auth_token(&existing, &token)?;
    std::fs::write(&config_path, &updated)
        .map_err(|error| format!("could not write config.toml: {error}"))?;
    // The config now carries a live secret — keep it as private as the
    // gateway's own `gateway-token` file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::write(manager.config_dir.join("gateway-token"), &token)
        .map_err(|error| format!("could not write gateway-token: {error}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        manager.stop();
        manager.ensure_available(&host, port)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Write (or remove) the `[gateway] tls` table in a config.toml body using
/// toml_edit, so every other key, comment, and ordering survive verbatim.
/// Enabling names an absolute cert/key pair — the pair the bundled binary's
/// `gateway cert` mints and the gateway's `load_tls` reads at boot.
/// Disabling removes the table but leaves the PEM files in place, so a
/// re-enable serves the same identity and phones re-pin nothing. Pure —
/// unit-tested.
pub(crate) fn set_gateway_tls_config(
    text: &str,
    enabled: bool,
    cert: &str,
    key: &str,
) -> Result<String, String> {
    let trimmed = text.trim();
    let mut doc = if trimmed.is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        trimmed
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| format!("config.toml is not valid TOML: {error}"))?
    };
    let gateway = doc
        .entry("gateway")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            table.into()
        })
        .as_table_mut()
        .ok_or_else(|| "`gateway` exists in config.toml but is not a table".to_string())?;
    if enabled {
        let tls = gateway
            .entry("tls")
            .or_insert_with(|| {
                let mut tls = toml_edit::Table::new();
                tls.set_implicit(true);
                tls.into()
            })
            .as_table_mut()
            .ok_or_else(|| "`gateway.tls` exists in config.toml but is not a table".to_string())?;
        tls.insert("cert", toml_edit::value(cert));
        tls.insert("key", toml_edit::value(key));
    } else {
        gateway.remove("tls");
    }
    Ok(doc.to_string())
}

/// The cert/key pair the HTTPS listener serves, minting first if absent.
/// Minting runs the bundled binary's `gateway cert` against this config's
/// dir: the certificate shape (ECDSA P-256, iOS-compatible validity, every
/// interface address as a SAN) is decided once in the gateway crate, not
/// duplicated here. An existing pair is reused, so toggling off and back on
/// keeps the same fingerprint.
fn ensure_pairing_certificate(manager: &GatewayManager) -> Result<(String, String), String> {
    let certs_dir = manager.config_dir.join("certs");
    let cert = certs_dir.join("gateway-cert.pem");
    let key = certs_dir.join("gateway-key.pem");
    if cert.is_file() && key.is_file() {
        return Ok((
            cert.to_string_lossy().to_string(),
            key.to_string_lossy().to_string(),
        ));
    }
    std::fs::create_dir_all(&certs_dir)
        .map_err(|error| format!("could not create {}: {error}", certs_dir.display()))?;
    let output = std::process::Command::new(&manager.binary)
        .arg("gateway")
        .arg("cert")
        .arg("-c")
        .arg(manager.config_dir.join("config.toml"))
        .arg("--out-dir")
        .arg(&certs_dir)
        .output()
        .map_err(|error| format!("could not run the bundled cert generator: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "certificate generation failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    if !(cert.is_file() && key.is_file()) {
        return Err("certificate generation reported success but wrote no PEM pair".to_string());
    }
    Ok((
        cert.to_string_lossy().to_string(),
        key.to_string_lossy().to_string(),
    ))
}

/// The Pair sheet's HTTPS switch: mint a self-signed certificate for this
/// Mac's addresses on first enable, write `[gateway] tls` into the config
/// (comment- and order-preserving), and restart the gateway child so the
/// second listener comes up. Disabling removes the table and restarts; the
/// PEM pair stays for re-enable. The direction is also persisted as the
/// `pairing-tls-off` marker: broadcast-on writes the table by default, so an
/// explicit off must outlive it (and a turn-on clears the marker).
/// `pairing_tls` reads the same config on the modal's next facts pass, so
/// the QR flips to an `https://` origin carrying the certificate's
/// fingerprint without the operator ever editing TOML.
#[tauri::command]
pub(crate) async fn set_gateway_tls(
    manager: State<'_, GatewayManager>,
    base_url: String,
    enabled: bool,
) -> Result<(), String> {
    let (host, port) = loopback_host(&base_url)?;
    // Clone the manager out of the request-scoped State — spawn_blocking
    // needs 'static (same pattern as set_remote_broadcast).
    let manager = manager.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let config_path = manager.config_dir.join("config.toml");
        let existing = std::fs::read_to_string(&config_path).unwrap_or_default();
        let (cert, key) = if enabled {
            ensure_pairing_certificate(&manager)?
        } else {
            (String::new(), String::new())
        };
        let updated = set_gateway_tls_config(&existing, enabled, &cert, &key)?;
        std::fs::write(&config_path, &updated)
            .map_err(|error| format!("could not write config.toml: {error}"))?;
        // The marker is what makes an explicit off survive the next
        // broadcast-on (which writes the table by default); a turn-on clears
        // it. Best-effort: the config table is the serving truth either way.
        if enabled {
            let _ = std::fs::remove_file(pairing_tls_off_path(&manager.config_dir));
        } else {
            let _ = std::fs::write(pairing_tls_off_path(&manager.config_dir), "off\n");
        }
        // stop() flips the stopped flag; ensure_available's spawn branch
        // resets it before bringing the new child up (the same restart
        // handshake the broadcast toggle uses).
        manager.stop();
        manager.ensure_available(&host, port)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The bind a broadcast state maps to: every interface (a phone on this Wi-Fi
/// can reach it) or loopback only. Pure — unit-tested.
pub(crate) fn broadcast_bind(enabled: bool) -> &'static str {
    if enabled {
        "0.0.0.0"
    } else {
        "127.0.0.1"
    }
}

/// Whether a broadcast toggle must also write the stable token into
/// `[gateway.auth]`: only when turning broadcasting ON and the config carries
/// no usable token. Turning it off must never mint one — the switch is a bind
/// change, and rotation is what replaces a secret. Pure — unit-tested.
pub(crate) fn broadcast_needs_token_write(enabled: bool, has_config_token: bool) -> bool {
    enabled && !has_config_token
}

/// Where the operator's TLS opt-out lives. Not a secret — an on-disk "the
/// operator turned pairing HTTPS off" bit — so it sits in the config dir
/// beside `pairing-address`.
fn pairing_tls_off_path(config_dir: &std::path::Path) -> std::path::PathBuf {
    config_dir.join("pairing-tls-off")
}

/// Whether the operator explicitly turned pairing HTTPS off. The marker is
/// the only way an explicit off survives: the config's `[gateway] tls` table
/// is the serving truth, so when the table is present it wins regardless of
/// the marker.
fn pairing_tls_opted_out(config_dir: &std::path::Path) -> bool {
    pairing_tls_off_path(config_dir).exists()
}

/// Whether broadcast-on should write `[gateway] tls`: by default yes — that
/// is the pairing default — unless the operator opted out or the table is
/// already configured (then it is the serving truth and is left alone).
/// Pure — unit-tested.
fn broadcast_writes_tls(has_tls_table: bool, opted_out: bool) -> bool {
    !has_tls_table && !opted_out
}

/// The pairing modal's broadcast switch: `enabled` binds the gateway to every
/// interface (`0.0.0.0`, so a phone on this Wi-Fi can reach it), `false` puts
/// it back on loopback — the true off switch, since it also cuts every already
/// paired device. Both directions rewrite `[gateway] bind` in the gateway's
/// config.toml (comment- and order-preserving) and restart the gateway child
/// so the listener rebinds.
///
/// Turning broadcasting ON also writes `[gateway] tls` by default — pairing
/// rides HTTPS without a second click — minting the certificate pair on
/// first use and landing the bind change, the table, and the restart in ONE
/// config write and ONE restart. An explicit opt-out (the sheet's Turn off
/// HTTPS, persisted as the `pairing-tls-off` marker) keeps HTTPS off, and a
/// table already in the config is the serving truth and is never rewritten.
///
/// A non-loopback bind needs an explicit `[gateway.auth]` token at
/// config-validation time — the env handoff to the child doesn't count — so
/// when the config carries no usable token, the stable pairing token (the same
/// one the QR encodes and spawned children receive) is written into
/// `[gateway.auth]` in the same edit. Skipping that write leaves a config the
/// gateway refuses to load: the restart dies in `Config::validate` and the
/// shell's spawn loop can never recover. Turning broadcasting off leaves the
/// token in place — rotation, not the switch, is what revokes it.
#[tauri::command]
pub(crate) async fn set_remote_broadcast(
    manager: State<'_, GatewayManager>,
    base_url: String,
    enabled: bool,
) -> Result<(), String> {
    let (host, port) = loopback_host(&base_url)?;
    // Clone the manager out of the request-scoped State — spawn_blocking
    // needs 'static (same pattern as gateway_request's manager clone).
    let manager = manager.inner().clone();
    // Only write a token when the config has none — an operator-set explicit
    // token always wins and must never be clobbered. `load_or_mint` also
    // persists the stable token file when absent, so the QR's token, the
    // child's env handoff, and the config all agree.
    let token_to_write =
        broadcast_needs_token_write(enabled, manager.read_gateway_token().is_some())
            .then(|| load_or_mint_gateway_token(&manager.config_dir));
    tauri::async_runtime::spawn_blocking(move || {
        let config_path = manager.config_dir.join("config.toml");
        let existing = std::fs::read_to_string(&config_path).unwrap_or_default();
        // Pairing rides HTTPS by default: broadcast-on lands the `[gateway]
        // tls` table in the same edit as the bind — the certificate mint and
        // the bind change succeed together or nothing is written, so a failed
        // mint can never leave a half-applied toggle behind.
        let writes_tls = enabled
            && broadcast_writes_tls(
                pairing_tls(&manager.config_dir).is_some(),
                pairing_tls_opted_out(&manager.config_dir),
            );
        let bound = set_gateway_bind(
            &existing,
            broadcast_bind(enabled),
            token_to_write.as_deref(),
        )?;
        let updated = if writes_tls {
            let (cert, key) = ensure_pairing_certificate(&manager)?;
            set_gateway_tls_config(&bound, true, &cert, &key)?
        } else {
            bound
        };
        std::fs::write(&config_path, &updated)
            .map_err(|error| format!("could not write config.toml: {error}"))?;
        // The config now carries a live secret — keep it as private as the
        // gateway's own `gateway-token` file. Best-effort.
        #[cfg(unix)]
        if token_to_write.is_some() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600));
        }
        // stop() flips the stopped flag; ensure_available's spawn branch
        // resets it before bringing the new child up (the same restart
        // handshake the rebuild-gateway flow uses).
        manager.stop();
        manager.ensure_available(&host, port)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod pairing_address_tests {
    use super::normalize_pairing_origin;

    #[test]
    fn a_certificate_pem_hashes_its_der() {
        // The bytes {1,2,3}: the fingerprint is over the DER, not the PEM text,
        // so a re-wrapped or re-indented file keeps the same pin.
        let pem = b"-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        let digest = super::cert_fingerprint_sha256(pem).expect("a certificate block hashes");
        assert_eq!(
            digest,
            "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81"
        );
        assert_eq!(digest.len(), 64);
        // No CERTIFICATE block is not a fingerprint.
        assert!(super::cert_fingerprint_sha256(b"not a pem").is_none());
    }

    #[test]
    fn tls_enable_writes_the_pair_and_disable_removes_it() {
        let existing = "[gateway]\nport = 18789\n# keep me\nbind = \"0.0.0.0\"\n";
        let enabled = super::set_gateway_tls_config(
            existing,
            true,
            "/cfg/certs/gateway-cert.pem",
            "/cfg/certs/gateway-key.pem",
        )
        .unwrap();
        assert!(enabled.contains("[gateway.tls]"));
        assert!(enabled.contains("cert = \"/cfg/certs/gateway-cert.pem\""));
        assert!(enabled.contains("key = \"/cfg/certs/gateway-key.pem\""));
        // The rest of the document survives: keys, comments, ordering.
        assert!(enabled.contains("# keep me"));
        assert!(enabled.contains("port = 18789"));
        assert!(enabled.contains("bind = \"0.0.0.0\""));
        let disabled = super::set_gateway_tls_config(&enabled, false, "", "").unwrap();
        assert!(!disabled.contains("tls"), "{disabled}");
        assert!(disabled.contains("# keep me"));
        assert!(disabled.contains("port = 18789"));
    }

    #[test]
    fn tls_enable_in_an_empty_config_starts_a_gateway_table() {
        let enabled = super::set_gateway_tls_config("", true, "/cert.pem", "/key.pem").unwrap();
        assert!(enabled.contains("[gateway.tls]"));
        let disabled = super::set_gateway_tls_config(&enabled, false, "", "").unwrap();
        assert!(!disabled.contains("[gateway"), "{disabled}");
    }

    #[test]
    fn broadcast_writes_tls_by_default_and_respects_the_opt_out() {
        // The default: broadcast-on with no table and no opt-out writes TLS.
        assert!(super::broadcast_writes_tls(false, false));
        // The operator's explicit off (the marker) survives broadcast-on.
        assert!(!super::broadcast_writes_tls(false, true));
        // A configured table is the serving truth — never rewritten here.
        assert!(!super::broadcast_writes_tls(true, false));
        assert!(!super::broadcast_writes_tls(true, true));
    }

    #[test]
    fn broadcast_composes_bind_and_tls_in_one_document() {
        // One pass, one write: the bind rewrite and the tls table land on the
        // same parsed document, with the untouched keys surviving both.
        let existing = "[gateway]\nport = 18789\n# keep me\n";
        let bound = super::set_gateway_bind(existing, "0.0.0.0", None).unwrap();
        let composed = super::set_gateway_tls_config(
            &bound,
            true,
            "/cfg/certs/gateway-cert.pem",
            "/cfg/certs/gateway-key.pem",
        )
        .unwrap();
        assert!(composed.contains("bind = \"0.0.0.0\""));
        assert!(composed.contains("[gateway.tls]"));
        assert!(composed.contains("port = 18789"));
        assert!(composed.contains("# keep me"));
    }

    #[test]
    fn the_tls_opt_out_marker_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!super::pairing_tls_opted_out(dir.path()));
        std::fs::write(super::pairing_tls_off_path(dir.path()), "off\n").unwrap();
        assert!(super::pairing_tls_opted_out(dir.path()));
        std::fs::remove_file(super::pairing_tls_off_path(dir.path())).unwrap();
        assert!(!super::pairing_tls_opted_out(dir.path()));
    }

    #[test]
    fn a_bare_host_dials_this_gateway_over_http() {
        assert_eq!(
            normalize_pairing_origin("192.168.1.20", 18789).unwrap(),
            "http://192.168.1.20:18789"
        );
        assert_eq!(
            normalize_pairing_origin("  mac.local  ", 18789).unwrap(),
            "http://mac.local:18789"
        );
    }

    #[test]
    fn an_explicit_scheme_or_port_is_taken_verbatim() {
        // The operator's own domain: fronting the gateway with TLS must not
        // need this shell to know anything about the proxy in front of it.
        assert_eq!(
            normalize_pairing_origin("https://ox.example.com", 18789).unwrap(),
            "https://ox.example.com"
        );
        assert_eq!(
            normalize_pairing_origin("https://ox.example.com:8443", 18789).unwrap(),
            "https://ox.example.com:8443"
        );
        assert_eq!(
            normalize_pairing_origin("mac.local:9000", 18789).unwrap(),
            "http://mac.local:9000"
        );
    }

    #[test]
    fn an_ipv6_literal_keeps_the_brackets_an_origin_needs() {
        assert_eq!(
            normalize_pairing_origin("[fd00::5]:8443", 18789).unwrap(),
            "http://[fd00::5]:8443"
        );
        assert_eq!(
            normalize_pairing_origin("https://[fd00::5]", 18789).unwrap(),
            "https://[fd00::5]"
        );
    }

    #[test]
    fn anything_that_is_not_an_origin_is_refused() {
        for junk in [
            "",
            "   ",
            "http://host/path",
            "host?q=1",
            "user@host",
            "ftp://host",
            "host:0",
            "host:70000",
            "-bad.example",
            "bad-.example",
            "two words",
            "host\\path",
            "http://[fd00::5",
        ] {
            assert!(
                normalize_pairing_origin(junk, 18789).is_err(),
                "{junk:?} must not become a pairing origin"
            );
        }
    }
}
