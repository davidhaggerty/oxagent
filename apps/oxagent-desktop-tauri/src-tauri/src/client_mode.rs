//! Client mode: this app as a client of a gateway running on another Mac (the
//! Connect-to-another-Mac flow). The pasted link is the one that Mac's Pair
//! sheet hands out — `http://<host>:<port>/#pair=<claim code>` — the same link
//! a phone scans. The code is claimed against that host for a device token, so
//! this Mac holds its own revocable `oxd_…` identity and never the host's
//! master token. Two files under the config dir carry the state: `remote-host`
//! (`host:port`; its presence IS client mode) and `remote-token` (0600).
//! Client mode changes the shell's posture: the bundled gateway never spawns,
//! the local port and PID file are never touched, and every REST/SSE hop
//! bridges to the paired host — enforced by `GatewayManager::resolve_gateway_host`,
//! which accepts loopback or the paired target and nothing else.

use crate::GatewayManager;
use tauri::State;

/// The paired remote gateway the shell bridges to in client mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteTarget {
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl RemoteTarget {
    const HOST_FILE: &'static str = "remote-host";
    const TOKEN_FILE: &'static str = "remote-token";

    /// Read the persisted target. `None` (any read/parse failure included)
    /// means local mode — a corrupt host line must not silently redirect
    /// hops, so it degrades to local rather than to a broken client.
    pub(crate) fn load(config_dir: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(config_dir.join(Self::HOST_FILE)).ok()?;
        parse_host_port(text.trim())
    }

    fn save(&self, config_dir: &std::path::Path) -> Result<(), String> {
        std::fs::write(
            config_dir.join(Self::HOST_FILE),
            format!("{}:{}\n", self.host, self.port),
        )
        .map_err(|error| format!("Failed to save the remote gateway address: {error}"))
    }

    /// Remove both files. Best-effort per file: a missing file is already
    /// disconnected, and a failed removal must not leave the in-memory state
    /// and disk disagreeing silently — the error names the file.
    fn clear(config_dir: &std::path::Path) -> Result<(), String> {
        for name in [Self::HOST_FILE, Self::TOKEN_FILE] {
            let path = config_dir.join(name);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("Failed to remove {name}: {error}")),
            }
        }
        Ok(())
    }
}

/// The paired gateway's auth token. Validated on read: a 64-hex secret (the
/// host's `gateway-token`) or a per-device token (`oxd_` + 64 hex). Anything
/// else is treated as absent so a truncated file can't pin a broken secret.
pub(crate) fn read_remote_token(config_dir: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(config_dir.join(RemoteTarget::TOKEN_FILE)).ok()?;
    let token = text.trim();
    validate_remote_token(token).ok()?;
    Some(token.to_string())
}

fn validate_remote_token(token: &str) -> Result<(), String> {
    let hex = token.strip_prefix("oxd_").unwrap_or(token);
    let well_formed = hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    if well_formed {
        Ok(())
    } else {
        Err("Gateway token must be 64 hex characters (optionally oxd_-prefixed)".to_string())
    }
}

/// Parse `http://host[:port]` into (host, port) — no scheme-specific host
/// constraints here; callers layer loopback-only or paired-target-only rules.
/// IPv6 literals are rejected with a named error: the pairing links this
/// parses carry IPv4 LAN/tailnet addresses or DNS names, and `rsplit_once`
/// would mis-slice a bare `::1`-style authority.
pub(crate) fn parse_gateway_url(base_url: &str) -> Result<(String, u16), String> {
    let rest = base_url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| "Gateway URL must start with http://".to_string())?;
    let authority = rest.split('/').next().unwrap_or(rest);
    let (host, port) = authority
        .rsplit_once(':')
        .map(|(host, port)| {
            let parsed = port
                .parse::<u16>()
                .map_err(|_| "Gateway URL port must be a number".to_string())?;
            Ok::<_, String>((host.to_string(), parsed))
        })
        .unwrap_or_else(|| Ok((authority.to_string(), 80)))?;
    if host.contains(':') {
        return Err("Gateway URL host must be an IPv4 address or a name".to_string());
    }
    if host.is_empty() {
        return Err("Gateway URL has no host".to_string());
    }
    Ok((host, port))
}

fn parse_host_port(text: &str) -> Option<RemoteTarget> {
    let (host, port) = text.rsplit_once(':')?;
    let port = port.parse::<u16>().ok()?;
    let host = host.to_string();
    if host.is_empty() {
        return None;
    }
    Some(RemoteTarget { host, port })
}

/// What the frontend reads at boot to learn the shell's posture.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct ClientStatus {
    /// `"local"` (this app runs its own gateway) or `"remote"` (client of a
    /// paired gateway).
    mode: &'static str,
    /// The paired gateway's origin in client mode, else absent.
    base_url: Option<String>,
}

#[tauri::command]
pub(crate) fn client_status(manager: State<'_, GatewayManager>) -> ClientStatus {
    match manager.remote_target() {
        Some(target) => ClientStatus {
            mode: "remote",
            base_url: Some(format!("http://{}:{}", target.host, target.port)),
        },
        None => ClientStatus {
            mode: "local",
            base_url: None,
        },
    }
}

/// The claim code is 6 digits and single use, exactly what the host's Pair
/// sheet shows beside its QR.
const CLAIM_CODE_DIGITS: usize = 6;
/// The health probe's bound: the pooled client carries no request timeout
/// (streams share it), so a connect attempt must fail in seconds, not hang the
/// modal.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
/// The claim's bound, a beat longer than the probe: it writes a durable device
/// row on the host.
const CLAIM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

/// Enter client mode: validate, probe, claim, persist, adopt. Every check runs
/// before any state changes, so a typo'd address or a dead code never leaves
/// the app half-switched.
#[tauri::command]
pub(crate) async fn client_connect(
    manager: State<'_, GatewayManager>,
    base_url: String,
    code: String,
) -> Result<(), String> {
    let (host, port) = parse_gateway_url(&base_url)?;
    if matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
        return Err(
            "This Mac's own gateway is local mode already — paste the other Mac's Pair-sheet link"
                .to_string(),
        );
    }
    let code = validate_claim_code(&code)?;
    let target = RemoteTarget { host, port };
    let origin = format!("http://{}:{}", target.host, target.port);
    let client = manager.http.clone();
    probe_health(&client, &origin).await?;
    let token = claim_device_token(&client, &origin, &code).await?;
    target.save(&manager.config_dir)?;
    write_remote_token(&manager.config_dir, &token)?;
    manager.set_remote_target(Some(target));
    Ok(())
}

/// A Pair-sheet code is exactly the 6 digits that sheet prints. Anything else
/// is a paste that lost characters — say so here rather than spending a claim
/// attempt (and the host's per-peer failure budget) on it.
fn validate_claim_code(code: &str) -> Result<String, String> {
    let code = code.trim();
    let well_formed = code.len() == CLAIM_CODE_DIGITS && code.bytes().all(|b| b.is_ascii_digit());
    if well_formed {
        Ok(code.to_string())
    } else {
        Err("A pairing link carries a 6-digit code — copy the whole link from the other Mac's Pair sheet".to_string())
    }
}

/// Answer `/health` on the candidate host. GET, not HEAD: `/health` registers
/// GET only, and Axum answers a HEAD on a GET-only route with 405 — the probe
/// would refuse every healthy gateway.
async fn probe_health(client: &reqwest::Client, origin: &str) -> Result<(), String> {
    let url = format!("{origin}/health");
    let probed = tokio::time::timeout(PROBE_TIMEOUT, async {
        client.get(&url).send().await?.error_for_status()
    })
    .await;
    match probed {
        Err(_) => Err(format!(
            "{url} did not answer within 4s — check the address and that the other Mac is running OxAgent"
        )),
        Ok(Err(error)) => Err(format!("{url} is not reachable: {error}")),
        Ok(Ok(_)) => Ok(()),
    }
}

/// Trade the code for this Mac's own device token. `/api/v1/pairing/claim` is
/// the gateway's one unauthenticated `/api/v1` route by design — the code IS
/// the credential, single use and two minutes long — and it answers with an
/// `oxd_…` token that the host can revoke on its own, leaving its master
/// credential out of this Mac entirely.
async fn claim_device_token(
    client: &reqwest::Client,
    origin: &str,
    code: &str,
) -> Result<String, String> {
    let text = post_claim(client, origin, code).await?;
    let token = token_from_claim_body(&text)?;
    validate_remote_token(&token)?;
    Ok(token)
}

/// POST the claim and return the response body, mapping a refusal to the
/// gateway's own message (one text for wrong / expired / already-used codes —
/// no oracle) plus the next step.
async fn post_claim(client: &reqwest::Client, origin: &str, code: &str) -> Result<String, String> {
    let url = format!("{origin}/api/v1/pairing/claim");
    let body = serde_json::json!({
        "code": code,
        "name": client_device_name(),
    })
    .to_string();
    let claimed = tokio::time::timeout(CLAIM_TIMEOUT, async {
        client
            .post(&url)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
    })
    .await;
    let response = match claimed {
        Err(_) => {
            return Err(format!(
                "{url} did not answer within 6s — check that the other Mac is still broadcasting"
            ))
        }
        Ok(Err(error)) => return Err(format!("Claiming the pairing code failed: {error}")),
        Ok(Ok(response)) => response,
    };
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| format!("Reading the claim response failed: {error}"))?;
    if !status.is_success() {
        return Err(format!(
            "The other Mac refused the code ({status}): {}. Copy a fresh link from its Pair sheet — codes are single use and expire in two minutes.",
            claim_error_text(&text)
        ));
    }
    Ok(text)
}

/// The claim response's `token`, or a named error: a body without one means
/// the exchange did not happen, and storing anything else would pin a broken
/// credential.
fn token_from_claim_body(text: &str) -> Result<String, String> {
    let parsed: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| format!("The claim answer was not JSON: {error}"))?;
    parsed
        .get("token")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "The claim answer carried no device token".to_string())
}

/// The refusal body's `error`, else the raw body trimmed — never a panic on a
/// shape the gateway did not promise.
fn claim_error_text(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|parsed| {
            parsed
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.trim().chars().take(200).collect())
}

/// The name this Mac claims on the host, so the host's Kick row names the
/// device it would revoke.
fn client_device_name() -> String {
    match local_machine_name() {
        Some(name) => format!("{name} (OxAgent desktop)"),
        None => "OxAgent desktop".to_string(),
    }
}

/// This Mac's host name, best effort: a device label, never identity.
#[cfg(unix)]
fn local_machine_name() -> Option<String> {
    use std::ffi::CStr;
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` is a live writable array of the length passed in, and
    // `gethostname` truncates to it rather than writing past it.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&buffer)
        .ok()?
        .to_str()
        .ok()?
        .trim()
        .to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(unix))]
fn local_machine_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
}

fn write_remote_token(config_dir: &std::path::Path, token: &str) -> Result<(), String> {
    let path = config_dir.join(RemoteTarget::TOKEN_FILE);
    std::fs::write(&path, format!("{token}\n"))
        .map_err(|error| format!("Failed to save the paired token: {error}"))?;
    // The token unlocks the other Mac's gateway — 0600 like the credential it is.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("Failed to restrict the paired token file: {error}"))?;
    }
    Ok(())
}

/// Leave client mode: clear the persisted pair and revert to local. The
/// in-memory target drops BEFORE the files go so no in-flight hop adopts the
/// dying pair; the frontend reloads to re-run the boot path against the
/// local gateway.
#[tauri::command]
pub(crate) fn client_disconnect(manager: State<'_, GatewayManager>) -> Result<(), String> {
    manager.set_remote_target(None);
    RemoteTarget::clear(&manager.config_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_gateway_url_accepts_host_and_port() {
        assert_eq!(
            parse_gateway_url("http://192.168.1.20:18789"),
            Ok(("192.168.1.20".into(), 18789))
        );
        assert_eq!(
            parse_gateway_url("http://mini.tail1234.ts.net:18789/#token=abc"),
            Ok(("mini.tail1234.ts.net".into(), 18789))
        );
        assert_eq!(
            parse_gateway_url("http://mini.local"),
            Ok(("mini.local".into(), 80))
        );
    }

    #[test]
    fn parse_gateway_url_rejects_malformed() {
        assert!(parse_gateway_url("https://mini:18789").is_err());
        assert!(parse_gateway_url("http://mini:abc").is_err());
        assert!(parse_gateway_url("http://:18789").is_err());
        assert!(parse_gateway_url("http://::1:18789").is_err());
    }

    #[test]
    fn remote_token_validation() {
        let hex = "a".repeat(64);
        assert!(validate_remote_token(&hex).is_ok());
        assert!(validate_remote_token(&format!("oxd_{hex}")).is_ok());
        assert!(validate_remote_token("short").is_err());
        assert!(validate_remote_token(&"g".repeat(64)).is_err());
        assert!(validate_remote_token("").is_err());
    }

    #[test]
    fn target_round_trips_through_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = RemoteTarget {
            host: "10.0.0.7".into(),
            port: 18789,
        };
        target.save(dir.path()).unwrap();
        assert_eq!(RemoteTarget::load(dir.path()), Some(target));
        RemoteTarget::clear(dir.path()).unwrap();
        assert_eq!(RemoteTarget::load(dir.path()), None);
        // Clear is idempotent — a missing file is already disconnected.
        RemoteTarget::clear(dir.path()).unwrap();
    }

    #[test]
    fn corrupt_host_file_degrades_to_local() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(RemoteTarget::HOST_FILE), "no-port-here\n").unwrap();
        assert_eq!(RemoteTarget::load(dir.path()), None);
    }

    #[test]
    fn token_file_read_validates() {
        let dir = tempfile::tempdir().unwrap();
        let hex = "b".repeat(64);
        std::fs::write(
            dir.path().join(RemoteTarget::TOKEN_FILE),
            format!("{hex}\n"),
        )
        .unwrap();
        assert_eq!(read_remote_token(dir.path()).as_deref(), Some(hex.as_str()));
        std::fs::write(dir.path().join(RemoteTarget::TOKEN_FILE), "junk").unwrap();
        assert_eq!(read_remote_token(dir.path()), None);
    }

    #[test]
    fn written_token_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        write_remote_token(dir.path(), &"c".repeat(64)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(RemoteTarget::TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn claim_codes_are_the_six_digits_the_pair_sheet_shows() {
        assert_eq!(validate_claim_code(" 482913 "), Ok("482913".to_string()));
        // A paste that lost characters must not spend a claim attempt.
        assert!(validate_claim_code("48291").is_err());
        assert!(validate_claim_code("4829130").is_err());
        assert!(validate_claim_code("48a913").is_err());
        assert!(validate_claim_code("").is_err());
    }

    #[test]
    fn claim_body_yields_the_device_token() {
        let body = serde_json::json!({
            "device_id": "d1",
            "name": "laptop (OxAgent desktop)",
            "token": format!("oxd_{}", "c".repeat(64)),
            "created_at": "2026-10-13T00:00:00Z",
        })
        .to_string();
        let token = token_from_claim_body(&body).unwrap();
        assert!(validate_remote_token(&token).is_ok());
        // A body without a token exchanged nothing — never pin junk.
        assert!(token_from_claim_body(r#"{"device_id":"d1"}"#).is_err());
        assert!(token_from_claim_body("not json").is_err());
    }

    #[test]
    fn refusal_bodies_surface_the_gateways_own_message() {
        assert_eq!(
            claim_error_text(r#"{"error":"invalid or expired claim code"}"#),
            "invalid or expired claim code"
        );
        // A shape the gateway did not promise still yields text, not a panic.
        assert_eq!(claim_error_text("  plain refusal  "), "plain refusal");
        assert_eq!(claim_error_text(""), "");
    }

    #[test]
    fn the_claimed_device_name_is_never_empty() {
        // The host shows this in its Kick row: an empty name is a device the
        // operator cannot recognise to revoke.
        assert!(!client_device_name().trim().is_empty());
    }
}
