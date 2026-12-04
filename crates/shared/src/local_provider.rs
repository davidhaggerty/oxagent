//! The loopback-only carve-out for agent-driven provider setup.
//!
//! An agent's file tools are closed against the operator's credential state
//! (config dir, `secrets.json`, gateway token), so a model endpoint cannot be
//! registered by editing config.toml. The `provider_setup` tool registers one
//! through the runtime's provider service instead, and this module is the
//! boundary that keeps that path narrower than the operator's own UI: the
//! endpoint must name a server on this machine and no credential is accepted
//! at all. Cloud endpoints and their keys stay operator-only.

use crate::error::{Error, Result};

/// Local inference servers the setup tool probes for the operator, in the order
/// their model lists are reported. Every entry is loopback: the catalog exists
/// to answer "what is already running here", not to widen the endpoint set.
pub const KNOWN_LOCAL_ENDPOINTS: &[(&str, &str)] = &[
    ("LM Studio", "http://127.0.0.1:1234/v1"),
    ("Ollama", "http://127.0.0.1:11434/v1"),
    ("llama.cpp", "http://127.0.0.1:8080/v1"),
    ("vLLM", "http://127.0.0.1:8000/v1"),
];

/// The endpoint a local profile lands on when the model names no other: LM
/// Studio's default port, the same default the CLI wizard and the provider
/// form use for a fresh profile.
pub const DEFAULT_LOCAL_ENDPOINT: &str = "http://127.0.0.1:1234/v1";

/// The known server label for a normalized loopback base URL (`"Ollama"` for
/// `http://127.0.0.1:11434/v1`). `None` for an endpoint outside the catalog —
/// a self-hosted server on another port is still valid, just unnamed.
pub fn known_local_label(base_url: &str) -> Option<&'static str> {
    let canonical = canonical_form(base_url);
    KNOWN_LOCAL_ENDPOINTS
        .iter()
        .find(|(_, url)| canonical_form(url) == canonical)
        .map(|(label, _)| *label)
}

/// Lower-case scheme, host, and path with any loopback host folded to one
/// spelling — enough to compare an operator-typed endpoint with a catalog entry
/// (`localhost:11434` and `127.0.0.1:11434` are the same server).
fn canonical_form(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.to_ascii_lowercase();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, target) = rest.split_at(authority_end);
    let Ok((host, port)) = authority_parts(authority) else {
        return trimmed.to_ascii_lowercase();
    };
    let host = if is_loopback_host(&host) {
        "loopback".to_string()
    } else {
        host.to_ascii_lowercase()
    };
    format!(
        "{}://{}{}",
        scheme.to_ascii_lowercase(),
        authority_text(&host, port),
        target.to_ascii_lowercase()
    )
}

/// Validate and normalize a local provider endpoint.
///
/// Accepts only an absolute `http`/`https` URL whose host is loopback, with no
/// embedded credentials, query, fragment, or parent-directory segment. The
/// returned string is the endpoint to persist, so the caller never stores a
/// spelling this check did not see.
pub fn validate_loopback_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Config(format!(
            "A local endpoint is required (for example {DEFAULT_LOCAL_ENDPOINT})"
        )));
    }
    let (scheme, remainder) = trimmed.split_once("://").ok_or_else(|| {
        Error::Config(format!(
            "'{trimmed}' is not an absolute URL — a local endpoint looks like \
             {DEFAULT_LOCAL_ENDPOINT}"
        ))
    })?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(Error::Config(format!(
            "A local endpoint must be http or https, not '{scheme}'"
        )));
    }
    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    let (authority, target) = remainder.split_at(authority_end);
    if authority.is_empty() {
        return Err(Error::Config(format!(
            "'{trimmed}' names no host — a local endpoint looks like \
             {DEFAULT_LOCAL_ENDPOINT}"
        )));
    }
    if authority.contains('@') {
        return Err(Error::Config(
            "A local endpoint must not carry credentials in its URL — this tool \
             never handles an API key"
                .to_string(),
        ));
    }
    let (host, port) = authority_parts(authority)?;
    let host = host.to_ascii_lowercase();
    if !is_loopback_host(&host) {
        return Err(Error::Config(format!(
            "'{host}' is not this machine — the agent can only register a model \
             server on loopback (localhost, 127.0.0.1, or [::1]). A remote \
             endpoint and its key stay operator-only; add it from Settings → \
             Providers."
        )));
    }
    let target = target.trim_end_matches('/');
    if target.contains('?') || target.contains('#') {
        return Err(Error::Config(
            "A local endpoint must not carry a query string or fragment".to_string(),
        ));
    }
    if target.split('/').any(|segment| segment == "..") {
        return Err(Error::Config(
            "A local endpoint must not walk up its path".to_string(),
        ));
    }
    Ok(format!(
        "{scheme}://{}{target}",
        authority_text(&host, port)
    ))
}

/// The host and optional port of a URL authority (`[::1]:11434` → `("::1",
/// Some(11434))`). A port, when present, must parse as a non-zero `u16`; an
/// empty one (`host:`) is refused rather than silently dropped.
fn authority_parts(authority: &str) -> Result<(String, Option<u16>)> {
    let invalid_port = || {
        Error::Config(format!(
            "'{authority}' does not carry a valid port for an endpoint"
        ))
    };
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| Error::Config(format!("'{authority}' has an unterminated IPv6 host")))?;
        if after.is_empty() {
            return Ok((host.to_string(), None));
        }
        let port = after.strip_prefix(':').ok_or_else(invalid_port)?;
        return Ok((host.to_string(), Some(parse_port(port)?)));
    }
    match authority.split_once(':') {
        Some((host, port)) => Ok((host.to_string(), Some(parse_port(port)?))),
        None => Ok((authority.to_string(), None)),
    }
}

/// Render an authority back out of its parts, bracketing an IPv6 host.
fn authority_text(host: &str, port: Option<u16>) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

fn parse_port(port: &str) -> Result<u16> {
    match port.parse::<u16>() {
        Ok(value) if value > 0 => Ok(value),
        _ => Err(Error::Config(format!("'{port}' is not a valid port"))),
    }
}

/// Whether a host literal names this machine. Case-folded because the default
/// macOS filesystem and DNS names both fold `localhost`.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host == "::1" {
        return true;
    }
    let octets: Vec<&str> = host.split('.').collect();
    if octets.len() != 4 || octets[0] != "127" {
        return false;
    }
    octets
        .iter()
        .all(|octet| !octet.is_empty() && octet.parse::<u8>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_loopback_spellings_and_normalizes_the_trailing_slash() {
        for raw in [
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:11434/v1/",
            "  HTTP://LocalHost:1234/v1  ",
            "http://localhost:8080",
            "http://127.0.0.1:8000/v1",
            "http://[::1]:11434/v1",
        ] {
            assert!(
                validate_loopback_base_url(raw).is_ok(),
                "{raw} is a loopback endpoint"
            );
        }
        assert_eq!(
            validate_loopback_base_url("http://127.0.0.1:8000/v1/").unwrap(),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(
            validate_loopback_base_url("HTTP://LocalHost:1234/v1").unwrap(),
            "http://localhost:1234/v1"
        );
    }

    #[test]
    fn refuses_anything_that_is_not_a_loopback_http_endpoint() {
        for raw in [
            "",
            "api.openai.com/v1",
            "https://api.openai.com/v1",
            "http://192.168.1.5:11434/v1",
            "http://10.0.0.2/v1",
            "http://0.0.0.0:11434/v1",
            "http://localhost.example.com/v1",
            "http://127.0.0.256/v1",
            "http://user:key@127.0.0.1:11434/v1",
            "http://127.0.0.1:/v1",
            "http://127.0.0.1:0/v1",
            "http://127.0.0.1:11434/v1?key=secret",
            "http://127.0.0.1:11434/../admin",
            "ftp://127.0.0.1/v1",
            "http:///v1",
        ] {
            assert!(
                validate_loopback_base_url(raw).is_err(),
                "{raw} must not be accepted as a local endpoint"
            );
        }
    }

    #[test]
    fn refusal_of_a_remote_host_names_the_operator_surface() {
        let error = validate_loopback_base_url("https://api.anthropic.com/v1")
            .expect_err("a remote endpoint is not agent-registerable")
            .to_string();
        assert!(error.contains("not this machine"), "{error}");
        assert!(error.contains("Provider"), "{error}");
    }

    #[test]
    fn labels_the_catalogued_servers() {
        assert_eq!(
            known_local_label("http://127.0.0.1:11434/v1"),
            Some("Ollama")
        );
        assert_eq!(
            known_local_label("http://localhost:1234/v1/"),
            Some("LM Studio")
        );
        assert_eq!(known_local_label("http://127.0.0.1:9999/v1"), None);
    }
}
