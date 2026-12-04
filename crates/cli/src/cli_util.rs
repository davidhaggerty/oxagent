use super::*;

/// Load the configured Memory store for direct crate access.
pub(crate) async fn load_memory(
    config: &config::Config,
) -> anyhow::Result<Arc<runtime::memory::Store>> {
    Ok(runtime::open_store(config).await?)
}

/// Build a "did you mean …" hint from a set of known candidates. Returns an
/// empty string when nothing is close (by prefix or substring), so callers can
/// splice it into an error message unconditionally. Helps agentic/CLI users
/// recover from a typo'd id without a separate list round-trip.
pub(crate) fn suggest_similar(input: &str, candidates: &[String]) -> String {
    let lower = input.to_ascii_lowercase();
    // Prefer a prefix match, then a substring match; collect up to 3.
    let mut hits: Vec<&str> = Vec::new();
    for c in candidates {
        if c.to_ascii_lowercase().starts_with(&lower) {
            hits.push(c.as_str());
        }
    }
    if hits.is_empty() {
        for c in candidates {
            if c.to_ascii_lowercase().contains(&lower) {
                hits.push(c.as_str());
            }
        }
    }
    match hits.len() {
        0 => String::new(),
        _ => format!(
            "\nDid you mean: {}?",
            hits.iter()
                .take(3)
                .map(|h| format!("'{h}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Confirm a destructive action. Skips the prompt (returns true) when
/// `assume_yes` is set (the global `-y`/`--yes` flag). When stdin is not a TTY
/// and the caller did not pass `assume_yes`, auto-deny rather than hanging on a
/// prompt no one can answer — this makes accidental destruction in a pipe fail
/// loudly instead of blocking forever.
pub(crate) fn confirm_destructive(prompt: &str, assume_yes: bool) -> bool {
    if assume_yes {
        return true;
    }
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        eprintln!("Refusing to run a destructive action without a TTY. Pass --yes to confirm.");
        return false;
    }
    Confirm::with_theme(&ColorfulTheme::default())
        .with_prompt(prompt)
        .interact()
        .unwrap_or(false)
}

/// Percent-encode a query-string value (UTF-8 bytes; unreserved characters
/// pass through). The `--query` filter reaches the gateway inside a URL, so
/// spaces/`&`/`#` must not corrupt the path.
pub(crate) fn percent_encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Gateway-backed fetch + render tail — the canonical read-family shape the
/// `sessions`/`drafts` verbs all repeat: fetch the value, pretty-print it
/// under `--json`, else hand it to the prose printer. Wraps `gateway_json`
/// (same wire contract — errors surface identically); prose extras (pre-
/// lines, branchy else bodies) ride the closure. POST render verbs
/// (compact/undo/clear/init) pass their method + body.
#[allow(clippy::too_many_arguments)] // gateway_json's six params + the render tail
pub(crate) async fn read_json(
    config: &config::Config,
    config_path: Option<&Path>,
    method: reqwest::Method,
    path: String,
    body: Option<serde_json::Value>,
    base_url: Option<String>,
    json: bool,
    printer: impl FnOnce(&serde_json::Value),
) -> anyhow::Result<()> {
    let value = gateway_json(config, config_path, method, &path, body, base_url).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        printer(&value);
    }
    Ok(())
}

/// The tail half of the same shape, for verbs whose value arrived from a
/// GET-or-PATCH match or the `session_override` helper instead of a plain
/// GET — same `--json`/prose split over the already-fetched value.
pub(crate) fn print_json_or(
    value: &serde_json::Value,
    json: bool,
    printer: impl FnOnce(&serde_json::Value),
) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        printer(value);
    }
    Ok(())
}

pub(crate) fn absolute_project_path(path: PathBuf) -> anyhow::Result<String> {
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(path.to_string_lossy().to_string())
}
